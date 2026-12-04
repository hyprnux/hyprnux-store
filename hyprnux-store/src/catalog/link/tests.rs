use std::sync::Arc;

use super::*;
use crate::aur::{archive, fixture};
use crate::backend::pacman::index::{InstalledRow, OfferedRow};
use crate::backend::pacman::questions::ShownText;
use crate::backend::types::InstallReason;
use crate::catalog::appstream::{self, Origin};
use crate::catalog::community::VariantKind;
use crate::catalog::editorial::Editorial;
use crate::catalog::listing::{Context, ListQuery};
use crate::catalog::search::Disclosure;
use crate::catalog::snapshot::{Card, Snapshot};
use crate::catalog::swcatalog::{CollectionName, State, SwCatalog};
use crate::catalog::Status;
use crate::ident::SourceId;

pub(crate) const TELEGRAM: &str = "org.telegram.desktop";

fn name(text: &str) -> PackageName {
    text.parse().unwrap()
}

fn aur_id(text: &str) -> ItemId {
    DocId::Package(PackageKey::Aur { name: name(text) })
}

fn local_id(text: &str) -> ItemId {
    DocId::Package(PackageKey::Pacman {
        repo: None,
        name: name(text),
    })
}

fn app_id(text: &str) -> ItemId {
    DocId::App(text.parse().unwrap())
}

/// A package of `extra` whose `%URL%` is `url`.
fn offered(package: &str, url: Option<&str>) -> PackageRow {
    PackageRow {
        name: name(package),
        offered: Some(OfferedRow {
            repo: "extra".parse().unwrap(),
            version: Some(ShownText::new("5.0-1")),
            summary: Some(ShownText::new("Official")),
            download_bytes: None,
            installed_bytes: None,
            licenses: Vec::new(),
            build_date: None,
            pinned: true,
            url: url.map(str::to_owned),
        }),
        installed: None,
    }
}

/// A package only the local database has (an AUR install).
fn local(package: &str) -> PackageRow {
    PackageRow {
        name: name(package),
        offered: None,
        installed: Some(InstalledRow {
            version: ShownText::new("5.1-1"),
            reason: InstallReason::Explicit,
            summary: None,
            installed_bytes: None,
            install_date: Some(1_700_000_000),
            licenses: Vec::new(),
            build_date: None,
            update: false,
        }),
    }
}

/// One AUR package whose upstream is `url`.
fn aur(package: &str, url: &str) -> String {
    fixture::entry(package, "From the community")
        .replace(&format!("https://example.org/{package}"), url)
}

fn community(entries: &[String]) -> Arc<Community> {
    let read = archive::read(&fixture::archive(entries)).unwrap();
    Arc::new(Community::build(read, &"en".parse().unwrap()))
}

/// One desktop application per `(id, package, urls)`.
fn catalog(apps: &[(&str, &str, &str)]) -> SwCatalog {
    let components: String = apps
        .iter()
        .map(|(id, package, urls)| {
            format!(
                "<component type=\"desktop-application\"><id>{id}</id>\
                 <name>{package}</name><pkgname>{package}</pkgname>{urls}</component>"
            )
        })
        .collect();
    let xml = format!("<components version=\"1.0\">{components}</components>");
    SwCatalog {
        state: State::Present,
        collections: vec![(
            CollectionName::parse("extra.xml").unwrap(),
            appstream::parse(xml.as_bytes(), &Origin::default()).unwrap(),
        )],
        unread: Vec::new(),
    }
}

fn telegram_catalog() -> SwCatalog {
    catalog(&[(
        TELEGRAM,
        "telegram-desktop",
        "<url type=\"homepage\">https://desktop.telegram.org</url>\
         <url type=\"vcs-browser\">https://github.com/telegramdesktop/tdesktop</url>",
    )])
}

fn build(rows: &[PackageRow], catalog: &SwCatalog, aur: Option<&Arc<Community>>) -> Snapshot {
    let lang = "en".parse().unwrap();
    Snapshot::build_with(rows, catalog, &Editorial::empty(), &lang, 1, None, aur)
}

/// Telegram's official package with its community version (`-bin` and
/// `-git`), linked, as the window and its page see it; `installed` is the
/// package installed, if any.
pub(crate) fn telegram(installed: Option<&str>) -> Snapshot {
    let mut official = offered("telegram-desktop", Some("https://desktop.telegram.org/"));
    let mut rows = Vec::new();
    match installed {
        Some("telegram-desktop") => official.installed = local("telegram-desktop").installed,
        Some(other) => rows.push(local(other)),
        None => {}
    }
    rows.insert(0, official);
    let aur = community(&[
        aur("telegram-desktop-bin", "https://desktop.telegram.org"),
        aur(
            "telegram-desktop-git",
            "https://github.com/telegramdesktop/tdesktop.git",
        ),
    ]);
    build(&rows, &telegram_catalog(), Some(&aur))
}

fn kinds(snapshot: &Snapshot, id: &ItemId) -> Vec<VariantKind> {
    let item = snapshot.item(id).unwrap();
    snapshot
        .aur_entry(item)
        .map(|entry| entry.variants().map(|variant| variant.kind).collect())
        .unwrap_or_default()
}

fn sources(snapshot: &Snapshot, id: &ItemId) -> Vec<SourceId> {
    let item = snapshot.item(id).unwrap();
    item.sources.iter().map(|offer| offer.source).collect()
}

#[test]
fn the_official_package_its_bin_and_its_git_are_one_app() {
    // The binary's upstream is the package's `%URL%`; the development
    // version's is the component's vcs-browser, as a clone URL.
    let rows = [offered(
        "telegram-desktop",
        Some("https://desktop.telegram.org/"),
    )];
    let aur = community(&[
        aur("telegram-desktop-bin", "https://desktop.telegram.org"),
        aur(
            "telegram-desktop-git",
            "https://github.com/telegramdesktop/tdesktop.git",
        ),
    ]);
    let snapshot = build(&rows, &telegram_catalog(), Some(&aur));
    let app = app_id(TELEGRAM);
    assert_eq!(snapshot.items.len(), 1, "one card");
    assert_eq!(sources(&snapshot, &app), [SourceId::Pacman, SourceId::Aur]);
    assert_eq!(
        kinds(&snapshot, &app),
        [VariantKind::Binary, VariantKind::Nightly]
    );
    // Each AUR package's id is the app's page.
    for variant in ["telegram-desktop-bin", "telegram-desktop-git"] {
        assert_eq!(snapshot.item(&aur_id(variant)).unwrap().id, app);
        assert!(snapshot.links.joined.contains(&aur_id(variant)));
    }
    // Nothing installed: the official package is the only Offering.
    let item = snapshot.item(&app).unwrap();
    assert_eq!(item.entry.offerings().len(), 1);
    assert_eq!(item.card, Card::Install);
    // One card in a search: the app answers to the AUR names, and the
    // community's own results leave the joined items out.
    let hits = snapshot
        .search
        .search("telegram-desktop-bin", Disclosure::Advanced, 10);
    assert_eq!(hits.main.first().map(|hit| &hit.id), Some(&app));
    let list = ListQuery::new(Context::Search);
    let community = snapshot.community.as_deref().unwrap();
    assert!(community
        .find("telegram", &list, 10, &snapshot.links.joined)
        .is_empty());
    assert_eq!(
        community.find("telegram", &list, 10, &HashSet::new()).len(),
        2
    );
}

#[test]
fn the_name_alone_or_the_url_alone_never_links() {
    let rows = [offered(
        "telegram-desktop",
        Some("https://desktop.telegram.org/"),
    )];
    let aur = community(&[
        // The stem, another project.
        aur("telegram-desktop-bin", "https://example.org/fork"),
        // The project, another stem.
        aur("tdesktop-bin", "https://desktop.telegram.org"),
    ]);
    let snapshot = build(&rows, &telegram_catalog(), Some(&aur));
    let app = app_id(TELEGRAM);
    assert_eq!(sources(&snapshot, &app), [SourceId::Pacman]);
    assert!(snapshot.aur_entry(snapshot.item(&app).unwrap()).is_none());
    assert!(snapshot.links.joined.is_empty());
    // Each is still the community's own item.
    assert!(snapshot
        .item(&aur_id("tdesktop-bin"))
        .unwrap()
        .is_community());
    assert!(snapshot
        .item(&aur_id("telegram-desktop-bin"))
        .unwrap()
        .is_community());
}

#[test]
fn a_package_joins_on_its_own_url_never_on_another_package_of_the_app() {
    // One app, two packages: `foo` (the project's site) and `foo-libs`
    // (another site). The component names no URL of its own.
    let rows = [
        offered("foo", Some("https://foo.example.org")),
        offered("foo-libs", Some("https://libs.example.org")),
    ];
    let catalog = catalog(&[("org.example.Foo", "foo", "<pkgname>foo-libs</pkgname>")]);
    let app = app_id("org.example.Foo");

    // `foo-libs-bin` on foo's site: its stem is `foo-libs`, whose own URL
    // is another; foo's URL does not join it.
    let aur_only_libs = community(&[aur("foo-libs-bin", "https://foo.example.org")]);
    let snapshot = build(&rows, &catalog, Some(&aur_only_libs));
    assert!(snapshot.links.by_item.is_empty());
    assert!(snapshot
        .item(&aur_id("foo-libs-bin"))
        .unwrap()
        .is_community());

    // Beside it, `foo-bin` on foo's site joins, alone.
    let both = community(&[
        aur("foo-libs-bin", "https://foo.example.org"),
        aur("foo-bin", "https://foo.example.org"),
    ]);
    let snapshot = build(&rows, &catalog, Some(&both));
    assert_eq!(kinds(&snapshot, &app), [VariantKind::Binary]);
    assert!(snapshot.links.joined.contains(&aur_id("foo-bin")));
    assert!(!snapshot.links.joined.contains(&aur_id("foo-libs-bin")));
    assert!(snapshot
        .item(&aur_id("foo-libs-bin"))
        .unwrap()
        .is_community());
}

#[test]
fn chromium_and_google_chrome_stay_apart() {
    let rows = [offered("chromium", Some("https://www.chromium.org/Home"))];
    let aur = community(&[aur("google-chrome", "https://www.google.com/chrome")]);
    let snapshot = build(&rows, &catalog(&[]), Some(&aur));
    assert!(snapshot.links.by_item.is_empty());
    let chromium = DocId::Package(PackageKey::Pacman {
        repo: Some("extra".parse().unwrap()),
        name: name("chromium"),
    });
    assert_eq!(sources(&snapshot, &chromium), [SourceId::Pacman]);
}

#[test]
fn an_installed_bin_is_the_app_installed_from_the_aur() {
    let rows = [
        offered("telegram-desktop", Some("https://desktop.telegram.org")),
        local("telegram-desktop-bin"),
    ];
    let aur = community(&[aur("telegram-desktop-bin", "https://desktop.telegram.org")]);
    let snapshot = build(&rows, &telegram_catalog(), Some(&aur));
    let app = app_id(TELEGRAM);
    // No entry of its own: the app is installed once.
    assert_eq!(snapshot.items.len(), 1);
    assert_eq!(snapshot.installed.apps, [0]);
    let item = snapshot.item(&app).unwrap();
    assert!(item.installed);
    assert_eq!(item.card, Card::Open);
    assert_eq!(item.install_date, Some(1_700_000_000));
    let keys: Vec<&PackageKey> = item
        .entry
        .offerings()
        .iter()
        .map(|offering| &offering.key)
        .collect();
    assert_eq!(
        keys,
        [
            &PackageKey::Pacman {
                repo: Some("extra".parse().unwrap()),
                name: name("telegram-desktop"),
            },
            &PackageKey::Aur {
                name: name("telegram-desktop-bin"),
            },
        ]
    );
    let aur_offering = &item.entry.offerings()[1];
    assert!(matches!(aur_offering.status, Status::Installed { .. }));
    assert_eq!(aur_offering.listing, item.entry.offerings()[0].listing);
    assert_eq!(sources(&snapshot, &app), [SourceId::Pacman, SourceId::Aur]);
    // The local package's own id is the app's page.
    assert_eq!(
        snapshot.item(&local_id("telegram-desktop-bin")).unwrap().id,
        app
    );
}

#[test]
fn an_installed_bin_with_nothing_linked_keeps_its_own_entry() {
    let rows = [
        offered("telegram-desktop", Some("https://desktop.telegram.org")),
        local("telegram-desktop-bin"),
    ];
    let aur = community(&[aur("telegram-desktop-bin", "https://example.org/fork")]);
    let snapshot = build(&rows, &telegram_catalog(), Some(&aur));
    assert_eq!(snapshot.items.len(), 2);
    let own = snapshot.item(&local_id("telegram-desktop-bin")).unwrap();
    assert_eq!(own.id, local_id("telegram-desktop-bin"));
}

#[test]
fn an_aur_item_two_apps_claim_joins_neither() {
    // Two components name one package: both apps offer it.
    let rows = [offered("suite", Some("https://suite.example.org"))];
    let catalog = catalog(&[
        ("org.example.Writer", "suite", ""),
        ("org.example.Sheets", "suite", ""),
    ]);
    let aur = community(&[aur("suite-bin", "https://suite.example.org")]);
    let snapshot = build(&rows, &catalog, Some(&aur));
    assert_eq!(snapshot.items.len(), 2);
    assert!(snapshot.links.by_item.is_empty());
    assert!(snapshot.item(&aur_id("suite-bin")).unwrap().is_community());
}

#[test]
fn a_variant_named_as_the_official_package_is_never_joined() {
    let rows = [offered(
        "telegram-desktop",
        Some("https://desktop.telegram.org"),
    )];
    let aur = community(&[
        aur("telegram-desktop", "https://desktop.telegram.org"),
        aur("telegram-desktop-bin", "https://desktop.telegram.org"),
    ]);
    let snapshot = build(&rows, &telegram_catalog(), Some(&aur));
    assert_eq!(kinds(&snapshot, &app_id(TELEGRAM)), [VariantKind::Binary]);
}

#[test]
fn two_variants_of_one_kind_are_never_joined() {
    // Distinct names make it impossible across items of one stem; the join
    // still refuses rather than pick one.
    let aur = community(&[aur("telegram-desktop-bin", "https://desktop.telegram.org")]);
    let Entry::Aur(entry) = &aur.items[0].entry else {
        unreachable!("a community item")
    };
    assert!(AurEntry::joined([entry, entry], |_| true).is_none());
    assert!(AurEntry::joined([entry], |_| false).is_none());
    assert_eq!(AurEntry::joined([entry], |_| true).as_ref(), Some(entry));
}

#[test]
fn without_the_aur_to_link_the_app_offers_pacman_only() {
    let rows = [offered(
        "telegram-desktop",
        Some("https://desktop.telegram.org"),
    )];
    let aur = community(&[aur("telegram-desktop-bin", "https://desktop.telegram.org")]);
    let snapshot = build(&rows, &telegram_catalog(), None).with_community(Some(aur));
    let app = app_id(TELEGRAM);
    assert_eq!(sources(&snapshot, &app), [SourceId::Pacman]);
    assert!(snapshot.links.by_item.is_empty());
    assert!(snapshot
        .item(&aur_id("telegram-desktop-bin"))
        .unwrap()
        .is_community());
}

/// What one link gives, in a form to compare: the entries after it, and
/// each joined entry's variants and the joined items, sorted.
type Linked = (Vec<Entry>, Vec<(ItemId, AurEntry)>, Vec<ItemId>);

fn link_once(entries: &mut Vec<Entry>, rows: &[PackageRow], aur: &Community) -> Linked {
    let links = link(entries, rows, aur);
    let mut by_item: Vec<(ItemId, AurEntry)> = links.by_item.into_iter().collect();
    by_item.sort_by(|a, b| a.0.cmp(&b.0));
    let mut joined: Vec<ItemId> = links.joined.into_iter().collect();
    joined.sort();
    (entries.clone(), by_item, joined)
}

/// Telegram's official package, its `-bin` installed, and the AUR's `-bin`
/// and `-git`, with an AUR package of no app.
fn telegram_inputs() -> (Vec<PackageRow>, Vec<String>) {
    let rows = vec![
        offered("telegram-desktop", Some("https://desktop.telegram.org/")),
        local("telegram-desktop-bin"),
        offered("chromium", Some("https://www.chromium.org/Home")),
    ];
    let aur = vec![
        aur("telegram-desktop-bin", "https://desktop.telegram.org"),
        aur(
            "telegram-desktop-git",
            "https://github.com/telegramdesktop/tdesktop.git",
        ),
        aur("google-chrome", "https://www.google.com/chrome"),
    ];
    (rows, aur)
}

#[test]
fn linking_twice_is_linking_once() {
    let (rows, aur) = telegram_inputs();
    let aur = community(&aur);
    let catalog = telegram_catalog();
    let mut entries = crate::catalog::merge::build(&rows, &catalog.collections).entries;
    let once = link_once(&mut entries, &rows, &aur);
    // The installed `-bin` was attached: one entry fewer than the merge's.
    assert_eq!(once.0.len(), 2);
    assert_eq!(once.1.len(), 1);
    assert_eq!(once.2.len(), 2);
    // Linked again over what the first link left: the same entries and the
    // same joins (the attached variant is not attached twice).
    let twice = link_once(&mut entries, &rows, &aur);
    assert_eq!(once, twice);
}

#[test]
fn the_link_does_not_depend_on_the_order_of_the_inputs() {
    let (rows, aur) = telegram_inputs();
    let catalog = telegram_catalog();
    let first = {
        let mut entries = crate::catalog::merge::build(&rows, &catalog.collections).entries;
        link_once(&mut entries, &rows, &community(&aur))
    };
    assert_eq!(first.1.len(), 1);
    // Every rotation of the rows and of the AUR's packages, and each
    // reversed.
    for turn in 0..rows.len() {
        for spin in 0..aur.len() {
            for reverse in [false, true] {
                let mut rows = rows.clone();
                rows.rotate_left(turn);
                let mut aur = aur.clone();
                aur.rotate_left(spin);
                if reverse {
                    rows.reverse();
                    aur.reverse();
                }
                let mut entries = crate::catalog::merge::build(&rows, &catalog.collections).entries;
                let linked = link_once(&mut entries, &rows, &community(&aur));
                assert_eq!(linked, first, "turn {turn}, spin {spin}, reverse {reverse}");
            }
        }
    }
}

/// Microsoft's build of VS Code is not Arch's Code - OSS (`code`), even
/// with the same upstream written: its stem is another name.
#[test]
fn visual_studio_code_bin_never_joins_archs_code() {
    let rows = [offered("code", Some("https://github.com/microsoft/vscode"))];
    let catalog = catalog(&[(
        "code-oss.desktop",
        "code",
        "<url type=\"homepage\">https://github.com/microsoft/vscode</url>",
    )]);
    let aur = community(&[
        aur("visual-studio-code-bin", "https://code.visualstudio.com/"),
        aur(
            "visual-studio-code-insiders-bin",
            "https://github.com/microsoft/vscode",
        ),
    ]);
    let snapshot = build(&rows, &catalog, Some(&aur));
    let app = app_id("code-oss.desktop");
    assert_eq!(sources(&snapshot, &app), [SourceId::Pacman]);
    assert!(snapshot.links.by_item.is_empty());
    assert!(snapshot.links.joined.is_empty());
    for package in ["visual-studio-code-bin", "visual-studio-code-insiders-bin"] {
        assert!(snapshot.item(&aur_id(package)).unwrap().is_community());
    }
}
