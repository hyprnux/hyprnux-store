use super::*;
use crate::backend::pacman::index::{InstalledRow, OfferedRow};
use crate::backend::pacman::questions::ShownText;
use crate::catalog::appstream::{self, Origin};
use crate::catalog::license::LicenseKind;
use crate::catalog::swcatalog;
use crate::catalog::Block;
use crate::test_support::{catalog_root, catalog_rows};

fn name(text: &str) -> PackageName {
    text.parse().unwrap()
}

fn id(text: &str) -> AppId {
    text.parse().unwrap()
}

fn offered(repo: &str, version: &str) -> Option<OfferedRow> {
    Some(OfferedRow {
        repo: repo.parse().unwrap(),
        version: Some(ShownText::new(version)),
        summary: Some(ShownText::new("A public test package")),
        download_bytes: Some(1000),
        installed_bytes: Some(4000),
        licenses: Vec::new(),
        build_date: None,
        pinned: true,
        url: None,
    })
}

fn installed(version: &str, reason: InstallReason, date: u64) -> Option<InstalledRow> {
    Some(InstalledRow {
        version: ShownText::new(version),
        reason,
        summary: Some(ShownText::new("Installed summary")),
        installed_bytes: Some(4000),
        install_date: Some(date),
        licenses: Vec::new(),
        build_date: None,
        update: false,
    })
}

fn row(package: &str, offered: Option<OfferedRow>, installed: Option<InstalledRow>) -> PackageRow {
    PackageRow {
        name: name(package),
        offered,
        installed,
    }
}

/// A collection from the components given, as XML.
fn collection(file: &str, components: &str) -> (CollectionName, Collection) {
    let xml =
        format!("<?xml version=\"1.0\"?><components version=\"1.0\">{components}</components>");
    (
        CollectionName::parse(file).unwrap(),
        appstream::parse(xml.as_bytes(), &Origin::default()).unwrap(),
    )
}

fn component(kind: &str, app: &str, title: &str, packages: &[&str]) -> String {
    let packages: String = packages
        .iter()
        .map(|package| format!("<pkgname>{package}</pkgname>"))
        .collect();
    format!(
        "<component type=\"{kind}\"><id>{app}</id><name>{title}</name>\
         <summary>About {title}</summary>{packages}</component>"
    )
}

fn fixture() -> Merged {
    build(
        &catalog_rows(),
        &swcatalog::read(&catalog_root()).collections,
    )
}

fn find<'m>(merged: &'m Merged, wanted: &DocId) -> &'m Entry {
    merged
        .entries
        .iter()
        .find(|entry| entry.id() == *wanted)
        .unwrap_or_else(|| panic!("no {wanted:?}"))
}

fn app<'m>(merged: &'m Merged, text: &str) -> &'m AppEntry {
    match find(merged, &DocId::App(id(text))) {
        Entry::App(entry) => entry,
        other => panic!("{other:?}"),
    }
}

fn package<'m>(merged: &'m Merged, repo: Option<&str>, text: &str) -> &'m PackageEntry {
    let key = PackageKey::Pacman {
        repo: repo.map(|repo| repo.parse().unwrap()),
        name: name(text),
    };
    match find(merged, &DocId::Package(key)) {
        Entry::Package(entry) => entry,
        other => panic!("{other:?}"),
    }
}

#[test]
fn the_fixture_system_merges_into_its_apps_and_its_lone_packages() {
    let merged = fixture();
    let ids: Vec<DocId> = merged.entries.iter().map(Entry::id).collect();
    let mut sorted = ids.clone();
    sorted.sort();
    assert_eq!(ids, sorted);
    assert_eq!(merged.entries.len(), 9);
    assert_eq!(
        (merged.components, merged.dropped, merged.duplicates),
        (6, 0, 0)
    );

    let firefox = app(&merged, "org.mozilla.firefox");
    assert_eq!(firefox.app.kind(), Kind::Application);
    assert_eq!(firefox.reason, Reason::AppStreamApplication);
    assert_eq!(
        firefox.stock_icon.as_ref().map(IconName::as_str),
        Some("firefox")
    );
    // Its cached icons, under its own collection's origin.
    let cached = firefox.cached_icons.as_deref().expect("cached icons");
    assert_eq!(cached.origin.as_str(), "archlinux-arch-extra");
    let sizes: Vec<(&str, u32)> = cached
        .icons
        .iter()
        .map(|icon| (icon.name.as_str(), icon.width))
        .collect();
    assert_eq!(
        sizes,
        [
            ("firefox_firefox.jxl", 48),
            ("firefox_firefox.jxl", 64),
            ("firefox_firefox.jxl", 128)
        ]
    );
    assert_eq!(firefox.install_date, Some(1_790_000_000));
    let offering = &firefox.app.offerings()[0];
    assert_eq!(
        offering.key,
        PackageKey::Pacman {
            repo: Some("extra".parse().unwrap()),
            name: name("firefox")
        }
    );
    assert!(matches!(
        &offering.status,
        Status::Installed {
            reason: InstallReason::Explicit,
            offered: Some(_),
            ..
        }
    ));
    assert!(offering.download_bytes.is_some());

    // A font, installed as a dependency: a system component.
    let cantarell = app(&merged, "org.gnome.cantarell");
    assert_eq!(cantarell.app.kind(), Kind::System);
    assert_eq!(cantarell.reason, Reason::OtherAppStreamType);
    assert_eq!(cantarell.component_kind, ComponentKind::Font);
    assert!(cantarell.app.is_installed());

    let vlc = app(&merged, "org.videolan.vlc");
    assert_eq!(vlc.app.kind(), Kind::Application);
    assert!(!vlc.app.is_installed());
    assert!(
        matches!(&vlc.app.offerings()[0].status, Status::Available { version } if !version.is_empty())
    );

    let steam = app(&merged, "com.valvesoftware.Steam.desktop");
    assert_eq!(
        steam.app.offerings()[0]
            .key
            .repo_pkg()
            .unwrap()
            .repo()
            .as_str(),
        "multilib"
    );
    // plan9port is the package of the `acme.desktop` component.
    assert_eq!(app(&merged, "acme.desktop").app.kind(), Kind::Application);
    assert_eq!(app(&merged, "org.gimp.GIMP").app.kind(), Kind::Application);

    // The packages no kept component holds; blobby2's component has an id
    // AppId refuses, so it was never one.
    let zlib = package(&merged, Some("core"), "zlib");
    assert_eq!(
        (zlib.kind, zlib.reason),
        (Kind::System, Reason::OtherSystemComponent)
    );
    assert_eq!(zlib.install_date, Some(1_790_000_000));
    assert!(zlib.offering().is_installed());
    for lone in ["archlinux-appstream-data", "blobby2"] {
        let entry = package(&merged, Some("extra"), lone);
        assert_eq!(entry.kind, Kind::System, "{lone}");
        assert!(!entry.offering().is_installed());
        assert_eq!(
            entry
                .offering()
                .listing
                .name
                .get(&"en".parse().unwrap())
                .unwrap(),
            lone
        );
        assert!(!entry.offering().listing.summary.is_empty());
    }
}

#[test]
fn rows_and_collections_in_any_order_give_the_same_entries() {
    let rows = catalog_rows();
    let collections = swcatalog::read(&catalog_root()).collections;
    let first = build(&rows, &collections);

    let mut shuffled_rows = rows.clone();
    shuffled_rows.reverse();
    shuffled_rows.rotate_left(4);
    let reversed: Vec<&(CollectionName, Collection)> = collections.iter().rev().collect();
    let second = build(&shuffled_rows, reversed);
    assert_eq!(first, second);
}

#[test]
fn one_id_in_two_collections_is_one_app_and_the_first_collection_names_it() {
    let rows = [
        row("writer", offered("extra", "1-1"), None),
        row("writer-extras", offered("community", "2-1"), None),
    ];
    let a = collection(
        "a.xml",
        &component(
            "desktop-application",
            "org.example.Writer",
            "Writer A",
            &["writer"],
        ),
    );
    let b = collection(
        "b.xml",
        &component(
            "desktop-application",
            "org.example.Writer",
            "Writer B",
            &["writer-extras", "writer"],
        ),
    );
    // Given in reverse: the order is the collections' names.
    let merged = build(&rows, [&b, &a]);
    assert_eq!(merged.entries.len(), 1);
    assert_eq!(merged.duplicates, 1);
    let writer = app(&merged, "org.example.Writer");
    let names: Vec<String> = writer
        .app
        .offerings()
        .iter()
        .map(|offering| offering.key.repo_pkg().unwrap().name().to_string())
        .collect();
    // Sorted by key: the repository first.
    assert_eq!(names, ["writer-extras", "writer"]);
    for offering in writer.app.offerings() {
        assert_eq!(
            offering.listing.name.get(&"en".parse().unwrap()).unwrap(),
            "Writer A"
        );
    }
}

#[test]
fn cached_icons_keep_the_first_collection_s_origin_and_are_never_mixed() {
    let rows = [
        row("writer", offered("extra", "1-1"), None),
        row("sketch", offered("extra", "1-1"), None),
    ];
    let with_icon = |app: &str, package: &str, icon: &str| {
        format!(
            "<component type=\"desktop-application\"><id>{app}</id><name>N</name>\
             <summary>S</summary><pkgname>{package}</pkgname>\
             <icon type=\"cached\" width=\"64\" height=\"64\">{icon}</icon></component>"
        )
    };
    let parse = |file: &str, origin: &str, components: &str| {
        let xml = format!("<components version=\"1.0\"{origin}>{components}</components>");
        (
            CollectionName::parse(file).unwrap(),
            appstream::parse(xml.as_bytes(), &Origin::default()).unwrap(),
        )
    };
    // `a` names Writer first, with no cached icon; `b` has one for it, and
    // an origin `a` lacks.
    let a = parse(
        "a.xml",
        "",
        &[
            component(
                "desktop-application",
                "org.example.Writer",
                "W",
                &["writer"],
            ),
            with_icon("org.example.Sketch", "sketch", "sketch.jxl"),
        ]
        .concat(),
    );
    let b = parse(
        "b.xml",
        " origin=\"repo-b\"",
        &with_icon("org.example.Writer", "writer", "writer.jxl"),
    );
    let merged = build(&rows, [&b, &a]);
    // Writer's icon is `b`'s, under `b`'s folder: never used for `a`'s
    // component.
    assert_eq!(app(&merged, "org.example.Writer").cached_icons, None);
    // Sketch names one, but its collection has no origin: no folder to
    // look in.
    assert_eq!(app(&merged, "org.example.Sketch").cached_icons, None);

    let b_first = parse(
        "a.xml",
        " origin=\"repo-b\"",
        &with_icon("org.example.Writer", "writer", "writer.jxl"),
    );
    let merged = build(&rows, [&b_first]);
    let writer = app(&merged, "org.example.Writer");
    let cached = writer.cached_icons.as_deref().unwrap();
    assert_eq!(cached.origin.as_str(), "repo-b");
    assert_eq!(cached.icons[0].name.as_str(), "writer.jxl");
}

#[test]
fn a_component_whose_packages_are_gone_is_dropped_and_counted() {
    let rows = [row("present", offered("extra", "1-1"), None)];
    let collections = [collection(
        "extra.xml",
        &[
            component(
                "desktop-application",
                "org.example.Gone",
                "Gone",
                &["gone", "gone-too"],
            ),
            component(
                "desktop-application",
                "org.example.Kept",
                "Kept",
                &["gone", "present"],
            ),
        ]
        .concat(),
    )];
    let merged = build(&rows, &collections);
    assert_eq!((merged.components, merged.dropped), (1, 1));
    let kept = app(&merged, "org.example.Kept");
    assert_eq!(kept.app.offerings().len(), 1);
    assert!(merged
        .entries
        .iter()
        .all(|entry| entry.id() != DocId::App(id("org.example.Gone"))));
}

#[test]
fn apps_that_share_a_package_are_each_others_siblings() {
    let rows = [
        row(
            "office",
            offered("extra", "7-1"),
            installed("7-1", InstallReason::Explicit, 5),
        ),
        row("office-base", offered("extra", "7-1"), None),
    ];
    let collections = [collection(
        "extra.xml",
        &[
            component(
                "desktop-application",
                "org.example.Writer",
                "Writer",
                &["office"],
            ),
            component(
                "desktop-application",
                "org.example.Calc",
                "Calc",
                &["office"],
            ),
            component(
                "desktop-application",
                "org.example.Base",
                "Base",
                &["office-base"],
            ),
        ]
        .concat(),
    )];
    let merged = build(&rows, &collections);
    let siblings = |text: &str| app(&merged, text).app.offerings()[0].siblings.clone();
    assert_eq!(siblings("org.example.Writer"), [id("org.example.Calc")]);
    assert_eq!(siblings("org.example.Calc"), [id("org.example.Writer")]);
    assert!(siblings("org.example.Base").is_empty());
    // A package held by apps is no package entry of its own.
    assert_eq!(merged.entries.len(), 3);
}

#[test]
fn a_package_only_installed_has_no_repository_and_no_offered_version() {
    let rows = [row(
        "handmade",
        None,
        installed("1-1", InstallReason::Explicit, 9),
    )];
    let merged = build(&rows, &[]);
    let entry = package(&merged, None, "handmade");
    assert_eq!(
        entry.offering().status,
        Status::Installed {
            version: "1-1".to_string(),
            reason: InstallReason::Explicit,
            offered: None,
            update: false,
        }
    );
    assert_eq!(
        entry
            .offering()
            .listing
            .summary
            .get(&"en".parse().unwrap())
            .unwrap(),
        "Installed summary"
    );
    assert_eq!(entry.offering().download_bytes, None);
}

#[test]
fn terminal_programs_sort_as_system_until_desktop_files_and_file_lists_are_read() {
    // Pinned on purpose: htop and xterm ship a terminal launcher, yt-dlp
    // only programs in /usr/bin. Neither fact is read yet, so the rules that
    // would make them tools never fire. When they are read, this test
    // changes with them.
    let rows: Vec<PackageRow> = ["htop", "yt-dlp", "xterm"]
        .into_iter()
        .map(|package| {
            row(
                package,
                offered("extra", "1-1"),
                installed("1-1", InstallReason::Explicit, 1),
            )
        })
        .collect();
    let merged = build(&rows, &[]);
    assert_eq!(merged.entries.len(), 3);
    for entry in &merged.entries {
        assert_eq!(
            (entry.kind(), entry.reason()),
            (Kind::System, Reason::OtherSystemComponent),
            "{:?}",
            entry.id()
        );
    }
}

#[test]
fn a_debug_package_is_a_system_component_by_its_own_rule() {
    let rows = [row("firefox-debug", offered("extra", "1-1"), None)];
    let merged = build(&rows, &[]);
    assert_eq!(merged.entries[0].reason(), Reason::DebugPackage);
}

#[test]
fn an_app_is_installed_on_purpose_when_one_of_its_packages_is() {
    let rows = [
        row(
            "suite-core",
            offered("extra", "1-1"),
            installed("1-1", InstallReason::Dependency, 3),
        ),
        row(
            "suite",
            offered("extra", "1-1"),
            installed("1-1", InstallReason::Explicit, 7),
        ),
    ];
    let collections = [collection(
        "extra.xml",
        &component(
            "desktop-application",
            "org.example.Suite",
            "Suite",
            &["suite-core", "suite"],
        ),
    )];
    let merged = build(&rows, &collections);
    let suite = app(&merged, "org.example.Suite");
    assert_eq!(suite.install_date, Some(7));
    assert_eq!(suite.app.installed().count(), 2);
}

/// A row whose offered and installed entries carry these licenses and dates.
fn built(
    package: &str,
    offered_with: Option<(&[&str], Option<u64>)>,
    installed_with: Option<(&[&str], Option<u64>)>,
) -> PackageRow {
    let texts = |licenses: &[&str]| -> Vec<LicenseText> {
        licenses
            .iter()
            .map(|text| LicenseText::new(text).unwrap())
            .collect()
    };
    let mut row = row(
        package,
        offered_with.and(offered("extra", "1-1")),
        installed_with.and(installed("1-1", InstallReason::Explicit, 1)),
    );
    if let (Some((licenses, date)), Some(offered)) = (offered_with, row.offered.as_mut()) {
        offered.licenses = texts(licenses);
        offered.build_date = date;
    }
    if let (Some((licenses, date)), Some(installed)) = (installed_with, row.installed.as_mut()) {
        installed.licenses = texts(licenses);
        installed.build_date = date;
    }
    row
}

fn licensed_component(license: &str, packages: &[&str]) -> (CollectionName, Collection) {
    let packages: String = packages
        .iter()
        .map(|package| format!("<pkgname>{package}</pkgname>"))
        .collect();
    collection(
        "extra.xml",
        &format!(
            "<component type=\"desktop-application\"><id>org.example.Lic</id><name>Lic</name>\
             <summary>About</summary><project_license>{license}</project_license>{packages}\
             </component>"
        ),
    )
}

#[test]
fn a_package_entry_has_its_offered_license_and_build_date() {
    let rows = [
        built(
            "both",
            Some((&["MIT"], Some(300))),
            Some((&["GPL-2.0-only"], Some(100))),
        ),
        built("gone", None, Some((&["GPL-3.0-or-later"], Some(100)))),
        built("bare", Some((&[], None)), Some((&[], None))),
        // An offered entry with no license falls back to the installed one.
        built("half", Some((&[], Some(5))), Some((&["ISC"], Some(9)))),
    ];
    let merged = build(&rows, &[]);
    let of = |text: &str| package(&merged, Some("extra"), text);
    let shown = |entry: &PackageEntry| {
        entry
            .license
            .as_ref()
            .map(|license| (license.text.clone(), license.kind))
    };
    assert_eq!(
        shown(of("both")),
        Some(("MIT".to_string(), LicenseKind::Free))
    );
    assert_eq!(of("both").updated_at, Some(300));
    assert_eq!(of("bare").license, None);
    assert_eq!(of("bare").updated_at, None);
    assert_eq!(shown(of("half")).unwrap().0, "ISC");
    assert_eq!(of("half").updated_at, Some(5));
    // Installed only: its own facts.
    let gone = package(&merged, None, "gone");
    assert_eq!(gone.license.as_ref().unwrap().kind, LicenseKind::Free);
    assert_eq!(gone.updated_at, Some(100));
}

#[test]
fn an_app_shows_the_least_free_license_and_the_newest_build_of_its_packages() {
    let rows = [
        built("lic-core", Some((&["GPL-3.0-or-later"], Some(200))), None),
        built(
            "lic-data",
            Some((&["LicenseRef-Proprietary"], Some(900))),
            None,
        ),
    ];
    let collections = [licensed_component("MIT", &["lic-core", "lic-data"])];
    let merged = build(&rows, &collections);
    let entry = app(&merged, "org.example.Lic");
    // Pacman's word beats the component's MIT, and an unknown one is not
    // outvoted by the free one beside it.
    assert_eq!(entry.license.as_ref().unwrap().kind, LicenseKind::Unknown);
    assert_eq!(entry.updated_at, Some(900));

    let free = [
        built("lic-core", Some((&["GPL-3.0-or-later"], Some(200))), None),
        built("lic-data", Some((&["CC-BY-4.0"], Some(100))), None),
    ];
    let merged = build(&free, &collections);
    let entry = app(&merged, "org.example.Lic");
    assert_eq!(entry.license.as_ref().unwrap().kind, LicenseKind::Free);
    assert_eq!(entry.updated_at, Some(200));
}

#[test]
fn the_components_license_stands_in_only_when_pacman_gives_none() {
    let rows = [built("lic-core", Some((&[], None)), None)];
    let merged = build(&rows, &[licensed_component("MIT", &["lic-core"])]);
    let entry = app(&merged, "org.example.Lic");
    let license = entry.license.as_ref().unwrap();
    assert_eq!(
        (license.text.as_str(), license.kind),
        ("MIT", LicenseKind::Free)
    );
    // The same classifier: a reference is never guessed free.
    let merged = build(
        &rows,
        &[licensed_component("LicenseRef-Vendor", &["lic-core"])],
    );
    let entry = app(&merged, "org.example.Lic");
    assert_eq!(entry.license.as_ref().unwrap().kind, LicenseKind::Unknown);
    // Neither source: none.
    let merged = build(
        &rows,
        &[collection(
            "extra.xml",
            &component(
                "desktop-application",
                "org.example.Lic",
                "Lic",
                &["lic-core"],
            ),
        )],
    );
    assert_eq!(app(&merged, "org.example.Lic").license, None);
}

/// A component of any `kind` (`None` is an untyped one), with its
/// desktop-id launchables.
fn launching(kind: Option<&str>, app: &str, packages: &[&str], launchables: &[&str]) -> String {
    let kind = kind
        .map(|kind| format!(" type=\"{kind}\""))
        .unwrap_or_default();
    let packages: String = packages
        .iter()
        .map(|package| format!("<pkgname>{package}</pkgname>"))
        .collect();
    let launchables: String = launchables
        .iter()
        .map(|launchable| format!("<launchable type=\"desktop-id\">{launchable}</launchable>"))
        .collect();
    format!(
        "<component{kind}><id>{app}</id><name>{app}</name><summary>About {app}</summary>\
         {packages}{launchables}</component>"
    )
}

fn available(packages: &[&str]) -> Vec<PackageRow> {
    packages
        .iter()
        .map(|package| row(package, offered("extra", "1-1"), None))
        .collect()
}

/// The ids of the apps merged, in entry order.
fn app_ids(merged: &Merged) -> Vec<&str> {
    merged
        .entries
        .iter()
        .filter_map(|entry| match entry {
            Entry::App(entry) => Some(entry.app.id().as_str()),
            Entry::Package(_) | Entry::Aur(_) => None,
        })
        .collect()
}

const DESKTOP: Option<&str> = Some("desktop-application");

#[test]
fn an_untyped_component_folds_into_the_app_its_launchable_names() {
    let rows = available(&[
        "birdfont",
        "appx",
        "plug",
        "nolink",
        "kate",
        "tool",
        "tool-extra",
        "ed",
    ]);
    let components = [
        // The one fold: the same package, and the app's own launchable.
        launching(
            DESKTOP,
            "birdfont.desktop",
            &["birdfont"],
            &["birdfont.desktop"],
        ),
        launching(
            None,
            "org.birdfont.birdfont",
            &["birdfont"],
            &["birdfont.desktop"],
        ),
        // A launchable naming an app of another package.
        launching(DESKTOP, "appx.desktop", &["appx"], &["appx.desktop"]),
        launching(None, "org.example.Plug", &["plug"], &["appx.desktop"]),
        // No package: dropped, never folded.
        launching(None, "org.example.Orphan", &[], &["birdfont.desktop"]),
        // No launchable: a shared package alone is no identifier.
        launching(DESKTOP, "nolink.desktop", &["nolink"], &["nolink.desktop"]),
        launching(None, "org.example.Nolink", &["nolink"], &[]),
        // Two apps of one package, both named: no single app.
        launching(DESKTOP, "kate.desktop", &["kate"], &["kate.desktop"]),
        launching(DESKTOP, "kwrite.desktop", &["kate"], &["kwrite.desktop"]),
        launching(
            None,
            "org.kde.kate",
            &["kate"],
            &["kate.desktop", "kwrite.desktop"],
        ),
        // A package the app does not have.
        launching(DESKTOP, "tool.desktop", &["tool"], &["tool.desktop"]),
        launching(
            None,
            "org.example.Tool",
            &["tool", "tool-extra"],
            &["tool.desktop"],
        ),
        // An addon is not untyped.
        launching(DESKTOP, "ed.desktop", &["ed"], &["ed.desktop"]),
        launching(
            Some("addon"),
            "org.example.EdPlugin",
            &["ed"],
            &["ed.desktop"],
        ),
    ]
    .concat();
    let merged = build(&rows, &[collection("extra.xml", &components)]);

    assert_eq!(
        app_ids(&merged),
        [
            "appx.desktop",
            "birdfont.desktop",
            "ed.desktop",
            "kate.desktop",
            "kwrite.desktop",
            "nolink.desktop",
            "org.example.EdPlugin",
            "org.example.Nolink",
            "org.example.Plug",
            "org.example.Tool",
            "org.kde.kate",
            "tool.desktop",
        ]
    );
    assert_eq!(
        (merged.components, merged.folded, merged.dropped),
        (12, 1, 1)
    );
    let birdfont = app(&merged, "birdfont.desktop");
    assert_eq!(birdfont.app.aliases(), [id("org.birdfont.birdfont")]);
    // The folded component's package is the app's: no false sibling.
    assert!(birdfont.app.offerings()[0].siblings.is_empty());
    // A kept app is its own, aliases and all.
    for other in app_ids(&merged) {
        if other != "birdfont.desktop" {
            assert!(app(&merged, other).app.aliases().is_empty(), "{other}");
        }
    }
}

#[test]
fn a_component_folded_into_a_dropped_app_is_dropped_not_folded() {
    // The shape of the birdfont pair, with its package gone from the index:
    // the app has no package left, so it goes, and its metainfo with it.
    let rows = available(&["other"]);
    let components = [
        launching(
            DESKTOP,
            "birdfont.desktop",
            &["birdfont"],
            &["birdfont.desktop"],
        ),
        launching(
            None,
            "org.birdfont.birdfont",
            &["birdfont"],
            &["birdfont.desktop"],
        ),
    ]
    .concat();
    let merged = build(&rows, &[collection("extra.xml", &components)]);
    assert_eq!(
        (merged.components, merged.folded, merged.dropped),
        (0, 0, 2)
    );
}

#[test]
fn two_apps_of_one_package_are_never_folded_into() {
    // The shape of xpra: two apps with one name, and a metainfo naming both.
    let rows = available(&["xpra"]);
    let components = [
        launching(DESKTOP, "xpra.desktop", &["xpra"], &["xpra.desktop"]),
        launching(
            DESKTOP,
            "xpra-launcher.desktop",
            &["xpra"],
            &["xpra-launcher.desktop"],
        ),
        launching(
            None,
            "org.xpra.Xpra",
            &["xpra"],
            &["xpra.desktop", "xpra-launcher.desktop"],
        ),
    ]
    .concat();
    let merged = build(&rows, &[collection("extra.xml", &components)]);
    assert_eq!(
        app_ids(&merged),
        ["org.xpra.Xpra", "xpra-launcher.desktop", "xpra.desktop"]
    );
    assert_eq!((merged.components, merged.folded), (3, 0));
    let siblings = app(&merged, "xpra.desktop").app.offerings()[0]
        .siblings
        .len();
    assert_eq!(siblings, 2);
}

#[test]
fn a_launchable_into_another_package_folds_nothing() {
    // The shape of switchboard: the app's launchable is the id of a
    // component of another package.
    let rows = available(&["switchboard", "switchboard-plug-desktop"]);
    let settings = launching(
        DESKTOP,
        "io.elementary.settings",
        &["switchboard"],
        &["io.elementary.settings.desktop"],
    );
    let named = |kind: Option<&str>, launchables: &[&str]| {
        launching(
            kind,
            "io.elementary.settings.desktop",
            &["switchboard-plug-desktop"],
            launchables,
        )
    };
    for plug in [
        // An addon, as in the real catalogue.
        named(Some("addon"), &[]),
        // Untyped: only the package check keeps it apart.
        named(None, &[]),
        named(None, &["io.elementary.settings.desktop"]),
    ] {
        let merged = build(
            &rows,
            &[collection("extra.xml", &format!("{settings}{plug}"))],
        );
        assert_eq!(
            app_ids(&merged),
            ["io.elementary.settings", "io.elementary.settings.desktop"]
        );
        assert_eq!((merged.components, merged.folded), (2, 0));
        assert!(app(&merged, "io.elementary.settings")
            .app
            .aliases()
            .is_empty());
    }
}

/// An application and an untyped component of the same package, the second
/// holding what the first lacks.
fn birdfont_pair(app_fields: &str, untyped_fields: &str) -> String {
    format!(
        "<component type=\"desktop-application\"><id>birdfont.desktop</id>{app_fields}\
         <pkgname>birdfont</pkgname><launchable type=\"desktop-id\">birdfont.desktop</launchable>\
         </component>\
         <component><id>org.birdfont.birdfont</id>{untyped_fields}\
         <pkgname>birdfont</pkgname><launchable type=\"desktop-id\">birdfont.desktop</launchable>\
         </component>"
    )
}

#[test]
fn a_fold_fills_only_what_the_app_lacks() {
    let mut components = birdfont_pair(
        "<name>Birdfont</name><summary>Edit fonts</summary>\
         <description><p>From the desktop file</p></description>",
        "<name>birdfont-upstream</name><summary>Upstream summary</summary>\
         <description><p>Upstream description</p></description>\
         <developer><name>Johan</name></developer>\
         <project_license>MIT</project_license>",
    );
    // A second one, first by id: its developer is the one taken.
    components.push_str(
        "<component><id>aaa.birdfont</id><developer><name>Aaa</name></developer>\
         <pkgname>birdfont</pkgname><launchable type=\"desktop-id\">birdfont.desktop</launchable>\
         </component>",
    );
    let rows = [built("birdfont", Some((&[], None)), None)];
    let merged = build(&rows, &[collection("extra.xml", &components)]);
    assert_eq!((merged.components, merged.folded), (1, 2));
    assert_eq!(
        app(&merged, "birdfont.desktop").app.aliases(),
        [id("aaa.birdfont"), id("org.birdfont.birdfont")]
    );
    let birdfont = app(&merged, "birdfont.desktop");
    let listing = &birdfont.app.offerings()[0].listing;
    let en = "en".parse().unwrap();
    // What the app has, it keeps.
    assert_eq!(listing.component.as_ref(), Some(&id("birdfont.desktop")));
    assert_eq!(listing.name.get(&en).unwrap(), "Birdfont");
    assert_eq!(listing.summary.get(&en).unwrap(), "Edit fonts");
    let kept = vec![Block::Paragraph("From the desktop file".to_string())];
    assert_eq!(listing.description.get(&en).unwrap(), &kept);
    // What it lacks, it takes whole from the first folded component that has
    // it, in id order.
    assert_eq!(listing.developer.get(&en).unwrap(), "Aaa");
    assert_eq!(listing.license.as_deref(), Some("MIT"));
    // The entry's license reads the merged listing when pacman has none.
    let license = birdfont.license.as_ref().unwrap();
    assert_eq!(
        (license.text.as_str(), license.kind),
        ("MIT", LicenseKind::Free)
    );
    assert_eq!(birdfont.component_kind, ComponentKind::DesktopApplication);
}

#[test]
fn the_fold_is_the_same_in_any_component_or_collection_order() {
    let rows = available(&["birdfont"]);
    // The untyped component first, its app in a collection named before, and
    // the same untyped id again in a third.
    let desktop = launching(
        DESKTOP,
        "birdfont.desktop",
        &["birdfont"],
        &["birdfont.desktop"],
    );
    let untyped = launching(
        None,
        "org.birdfont.birdfont",
        &["birdfont"],
        &["birdfont.desktop"],
    );
    let a = collection("a.xml", &desktop);
    let b = collection("b.xml", &format!("{untyped}{desktop}"));
    let c = collection("c.xml", &untyped);

    let first = build(&rows, [&a, &b, &c]);
    assert_eq!(app_ids(&first), ["birdfont.desktop"]);
    assert_eq!(
        (first.components, first.folded, first.duplicates),
        (1, 1, 2)
    );
    assert_eq!(
        app(&first, "birdfont.desktop").app.aliases(),
        [id("org.birdfont.birdfont")]
    );
    for order in [
        [&a, &c, &b],
        [&b, &a, &c],
        [&b, &c, &a],
        [&c, &a, &b],
        [&c, &b, &a],
    ] {
        assert_eq!(build(&rows, order), first);
    }
    // And with the rows in another order.
    let mut reversed = rows.clone();
    reversed.reverse();
    assert_eq!(build(&reversed, [&c, &b, &a]), first);
}

/// Arch's catalog is read with its `<provides><id>` (the
/// fixture's GIMP was `gimp.desktop`), kept on the app for the Flatpak link.
#[test]
fn an_app_keeps_the_ids_its_arch_component_provides() {
    let catalog = swcatalog::read(&catalog_root());
    let gimp = catalog
        .collections
        .iter()
        .flat_map(|(_, collection)| &collection.components)
        .find(|component| component.id.as_str() == "org.gimp.GIMP")
        .unwrap();
    assert_eq!(gimp.provides, [id("gimp.desktop")]);
    let merged = build(&catalog_rows(), &catalog.collections);
    assert_eq!(app(&merged, "org.gimp.GIMP").provides, [id("gimp.desktop")]);
    // An app whose component provides nothing.
    assert!(app(&merged, "acme.desktop").provides.is_empty());
}
