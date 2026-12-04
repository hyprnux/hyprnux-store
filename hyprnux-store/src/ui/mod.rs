//! The store's screens and the pieces they share. `icons` draws app icons;
//! `page` is the drawing context and the scrolling body; `history`,
//! `shortcuts` and `format` are plain logic; the rest are the screens.

pub mod action_panel;
pub mod activity;
pub mod browse;
pub mod browsing;
pub mod cards;
pub mod categories;
pub mod closing;
pub mod discover;
pub mod format;
pub mod header;
pub mod history;
pub mod icons;
pub mod installed;
pub mod level;
pub mod nav;
pub mod package_id;
pub mod page;
pub mod refine;
pub mod review;
pub mod scroll_probe;
pub mod search;
pub mod shortcuts;
pub mod shots;
#[cfg(debug_assertions)]
pub mod sim_banner;
pub mod sources;
pub mod switch;
pub mod system;
pub mod updates;
pub mod variant_picker;
#[cfg(test)]
mod view_tests;
#[cfg(feature = "net")]
pub mod welcome;

/// The test catalog of the fixtures in `tests/fixtures/catalog`, in `lang`.
#[cfg(test)]
pub fn test_snapshot(lang: &str) -> crate::catalog::snapshot::Snapshot {
    use crate::catalog::swcatalog;
    use crate::test_support::{catalog_root, catalog_rows};
    let lang: crate::catalog::Lang = lang.parse().unwrap();
    let mut catalog = swcatalog::read(&catalog_root());
    catalog.retain_language(&lang);
    crate::catalog::snapshot::Snapshot::build(&catalog_rows(), &catalog, &lang, 1, None)
}

/// A snapshot (in English) of the AppStream `components` XML and these
/// packages, each `(name, installed)`.
#[cfg(test)]
pub fn test_snapshot_of(
    components: &str,
    packages: &[(String, bool)],
) -> crate::catalog::snapshot::Snapshot {
    use crate::backend::pacman::index::{InstalledRow, OfferedRow, PackageRow};
    use crate::backend::pacman::questions::ShownText;
    use crate::backend::types::InstallReason;
    use crate::catalog::appstream::{self, Origin};
    use crate::catalog::swcatalog::{CollectionName, State, SwCatalog};

    let rows: Vec<PackageRow> = packages
        .iter()
        .enumerate()
        .map(|(n, (name, installed))| PackageRow {
            name: name.parse().unwrap(),
            offered: Some(OfferedRow {
                repo: "extra".parse().unwrap(),
                version: Some(ShownText::new("1-1")),
                summary: Some(ShownText::new("A public test package")),
                download_bytes: None,
                installed_bytes: None,
                licenses: Vec::new(),
                build_date: None,
                pinned: true,
                url: None,
            }),
            installed: installed.then(|| InstalledRow {
                version: ShownText::new("1-1"),
                reason: InstallReason::Explicit,
                summary: None,
                installed_bytes: None,
                install_date: Some(n as u64),
                licenses: Vec::new(),
                build_date: None,
                update: false,
            }),
        })
        .collect();
    let xml = format!("<components version=\"1.0\">{components}</components>");
    let catalog = SwCatalog {
        state: State::Present,
        collections: vec![(
            CollectionName::parse("extra.xml").unwrap(),
            appstream::parse(xml.as_bytes(), &Origin::default()).unwrap(),
        )],
        unread: Vec::new(),
    };
    crate::catalog::snapshot::Snapshot::build(&rows, &catalog, &"en".parse().unwrap(), 1, None)
}

#[cfg(test)]
/// Apps `fireN`, tools `firetool`, and system packages that only share the
/// prefix, so every list of a search for « fire » has something.
pub fn test_fire_snapshot(apps: usize) -> crate::catalog::snapshot::Snapshot {
    let mut components = String::new();
    let mut rows = Vec::new();
    for n in 0..apps {
        components.push_str(&format!(
            "<component type=\"desktop-application\"><id>org.example.fire{n:03}</id>\
             <name>Fire {n:03}</name><summary>A public test app</summary>\
             <pkgname>fire{n:03}</pkgname></component>"
        ));
        rows.push((format!("fire{n:03}"), false));
    }
    components.push_str(
        "<component type=\"console-application\"><id>org.example.firetool</id>\
         <name>Fire tool</name><summary>A public test tool</summary>\
         <pkgname>firetool</pkgname></component>",
    );
    for name in ["firetool", "firewall-stack", "firmware-fire"] {
        rows.push((name.to_string(), false));
    }
    test_snapshot_of(&components, &rows)
}

#[cfg(test)]
/// Apps in the freedesktop categories named, `(category, how many)` each,
/// called `<category> NNN`; the first `installed` of them (in that order,
/// the last of these the most recent) are installed.
pub fn test_category_snapshot(
    groups: &[(&str, usize)],
    installed: usize,
) -> crate::catalog::snapshot::Snapshot {
    let mut components = String::new();
    let mut rows = Vec::new();
    for (category, count) in groups {
        for n in 0..*count {
            let name = format!("{category} {n:03}");
            let package = name.to_lowercase().replace(' ', "");
            components.push_str(&format!(
                "<component type=\"desktop-application\"><id>org.example.{package}</id>\
                 <name>{name}</name><summary>A public test app</summary>\
                 <pkgname>{package}</pkgname>\
                 <categories><category>{category}</category></categories></component>"
            ));
            rows.push((package, rows.len() < installed));
        }
    }
    test_snapshot_of(&components, &rows)
}

#[cfg(test)]
/// Two apps called « Agenda » in the Office category, from the packages
/// `gnome-agenda` and `maui-agenda`, and a `Calendar` app: what the package
/// line under a name is for.
pub fn test_agenda_snapshot() -> crate::catalog::snapshot::Snapshot {
    let mut components = String::new();
    let mut rows = Vec::new();
    for (id, name, package) in [
        ("org.gnome.Agenda", "Agenda", "gnome-agenda"),
        ("org.kde.mauiagenda", "Agenda", "maui-agenda"),
        ("org.example.calendar", "Calendar", "calendar"),
    ] {
        components.push_str(&format!(
            "<component type=\"desktop-application\"><id>{id}</id>\
             <name>{name}</name><summary>Plan your days</summary>\
             <pkgname>{package}</pkgname>\
             <categories><category>Office</category></categories></component>"
        ));
        rows.push((package.to_string(), false));
    }
    test_snapshot_of(&components, &rows)
}

#[cfg(test)]
/// Apps `Network 000`, `Network 001`... in the Internet category, each with
/// the license (its text and kind) given at its place, or none; all offered
/// by Arch's `extra`.
pub fn test_licensed_snapshot(
    licenses: &[Option<(&str, crate::catalog::license::LicenseKind)>],
) -> crate::catalog::snapshot::Snapshot {
    use crate::catalog::license::License;
    let mut snapshot = test_category_snapshot(&[("Network", licenses.len())], 0);
    for (n, license) in licenses.iter().enumerate() {
        let name = format!("Network {n:03}");
        let item = snapshot
            .items
            .iter_mut()
            .find(|item| item.name == name)
            .unwrap();
        item.license = license.map(|(text, kind)| License {
            custom: false,
            text: text.to_string(),
            kind,
        });
    }
    snapshot
}
