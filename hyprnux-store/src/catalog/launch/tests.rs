//! What « Ouvrir » starts: the choice among a package's launchers (the one
//! the component names, the unique visible one, never a guess), and the
//! snapshot that carries it. Data is inline; no file of the system is read.

use super::*;
use crate::backend::types::InstallReason;
use crate::catalog::snapshot::{Card, Snapshot};
use crate::catalog::{Listing, Localized};

const VISIBLE: &str = "[Desktop Entry]\nType=Application\nName=Demo\nExec=demo\nIcon=demo\n";
const TERMINAL: &str = "[Desktop Entry]\nType=Application\nName=Demo\nExec=demo\nTerminal=true\n";
const HIDDEN: &str = "[Desktop Entry]\nType=Application\nName=Demo\nExec=demo\nNoDisplay=true\n";
const NOT_AN_APP: &str = "[Desktop Entry]\nType=Link\nName=Demo\nURL=https://example.org\n";

/// The files one package lists, and what each launcher file says.
struct Fake {
    listed: Vec<&'static str>,
    entries: Vec<(&'static str, &'static str)>,
}

impl Fake {
    fn new(listed: &[&'static str], entries: &[(&'static str, &'static str)]) -> Self {
        Self {
            listed: listed.to_vec(),
            entries: entries.to_vec(),
        }
    }
}

impl Launchers for Fake {
    fn package_launchers(&self, _name: &PackageName, _version: &str) -> Vec<String> {
        self.listed.iter().map(|name| (*name).to_string()).collect()
    }

    fn entry(&self, file: &DesktopFileName) -> Option<DesktopEntry> {
        let (_, text) = self
            .entries
            .iter()
            .find(|(name, _)| *name == file.as_str())?;
        desktop::parse(text).ok()
    }
}

fn installed() -> Status {
    Status::Installed {
        version: "1-1".into(),
        reason: InstallReason::Explicit,
        offered: Some("1-1".into()),
        update: false,
    }
}

/// The Offering of the installed package `demo`, whose component is
/// `component` and declares `launchables`.
fn offering(component: Option<&str>, launchables: &[&str]) -> Offering {
    Offering::new(
        PackageKey::Pacman {
            repo: Some("extra".parse().unwrap()),
            name: "demo".parse().unwrap(),
        },
        installed(),
        Listing {
            component: component.map(|id| id.parse().unwrap()),
            name: Localized::untranslated("Demo".into()),
            launchables: launchables.iter().map(|text| (*text).to_string()).collect(),
            ..Listing::default()
        },
    )
}

fn file(name: &str) -> LaunchTarget {
    LaunchTarget::Desktop(name.parse().unwrap())
}

#[test]
fn the_one_visible_launcher_of_a_package_is_what_opens() {
    let fake = Fake::new(
        &["demo.desktop", "demo-hidden.desktop"],
        &[("demo.desktop", VISIBLE), ("demo-hidden.desktop", HIDDEN)],
    );
    assert_eq!(
        resolve(&[offering(None, &[])], &fake),
        Some(file("demo.desktop"))
    );
}

#[test]
fn two_visible_launchers_and_no_designated_one_open_nothing() {
    let fake = Fake::new(
        &["one.desktop", "two.desktop"],
        &[("one.desktop", VISIBLE), ("two.desktop", VISIBLE)],
    );
    assert_eq!(
        resolve(&[offering(Some("org.example.demo"), &[])], &fake),
        None
    );
}

#[test]
fn the_launcher_the_component_declares_is_chosen_among_several() {
    let fake = Fake::new(
        &["one.desktop", "two.desktop"],
        &[("one.desktop", VISIBLE), ("two.desktop", VISIBLE)],
    );
    assert_eq!(
        resolve(&[offering(None, &["two.desktop"])], &fake),
        Some(file("two.desktop"))
    );
    // Launchables in order: the first one the package lists.
    assert_eq!(
        resolve(
            &[offering(
                None,
                &["absent.desktop", "two.desktop", "one.desktop"]
            )],
            &fake
        ),
        Some(file("two.desktop"))
    );
}

#[test]
fn the_launcher_that_carries_the_components_id_is_chosen() {
    let fake = Fake::new(
        &["one.desktop", "org.example.demo.desktop"],
        &[
            ("one.desktop", VISIBLE),
            ("org.example.demo.desktop", VISIBLE),
        ],
    );
    assert_eq!(
        resolve(&[offering(Some("org.example.demo"), &[])], &fake),
        Some(file("org.example.demo.desktop"))
    );
    // An id that already ends in `.desktop` names the file as it is.
    let fake = Fake::new(
        &["one.desktop", "demo.desktop"],
        &[("one.desktop", VISIBLE), ("demo.desktop", VISIBLE)],
    );
    assert_eq!(
        resolve(&[offering(Some("demo.desktop"), &[])], &fake),
        Some(file("demo.desktop"))
    );
}

#[test]
fn a_designated_launcher_that_cannot_open_leaves_nothing_never_another() {
    for bad in [TERMINAL, HIDDEN, NOT_AN_APP] {
        let fake = Fake::new(
            &["main.desktop", "other.desktop"],
            &[("main.desktop", bad), ("other.desktop", VISIBLE)],
        );
        assert_eq!(resolve(&[offering(None, &["main.desktop"])], &fake), None);
    }
    // A designated one the file system does not give is none too.
    let fake = Fake::new(
        &["main.desktop", "other.desktop"],
        &[("other.desktop", VISIBLE)],
    );
    assert_eq!(resolve(&[offering(None, &["main.desktop"])], &fake), None);
}

#[test]
fn a_terminal_app_a_hidden_launcher_or_no_launcher_open_nothing() {
    for bad in [TERMINAL, HIDDEN, NOT_AN_APP] {
        let fake = Fake::new(&["demo.desktop"], &[("demo.desktop", bad)]);
        assert_eq!(resolve(&[offering(None, &[])], &fake), None);
    }
    assert_eq!(resolve(&[offering(None, &[])], &Fake::new(&[], &[])), None);
}

#[test]
fn a_launcher_the_package_does_not_list_is_never_taken() {
    // The file exists, the package's own list does not name it.
    let fake = Fake::new(&[], &[("demo.desktop", VISIBLE)]);
    assert_eq!(resolve(&[offering(None, &["demo.desktop"])], &fake), None);
    assert_eq!(
        resolve(&[offering(Some("org.example.demo"), &[])], &fake),
        None
    );
}

#[test]
fn a_name_that_is_not_a_plain_launcher_file_is_never_taken() {
    let fake = Fake::new(
        &[
            "-evil.desktop",
            ".hidden.desktop",
            "a b.desktop",
            "good.desktop",
        ],
        &[
            ("-evil.desktop", VISIBLE),
            (".hidden.desktop", VISIBLE),
            ("a b.desktop", VISIBLE),
            ("good.desktop", VISIBLE),
        ],
    );
    // The three that are no plain name are skipped, the fourth is alone.
    assert_eq!(
        resolve(&[offering(None, &[])], &fake),
        Some(file("good.desktop"))
    );
    // A declared launchable that is no plain name designates nothing.
    let fake = Fake::new(&["good.desktop"], &[("good.desktop", VISIBLE)]);
    assert_eq!(
        resolve(&[offering(None, &["../good.desktop", "-x.desktop"])], &fake),
        Some(file("good.desktop"))
    );
}

#[test]
fn a_package_that_is_not_installed_opens_nothing() {
    let mut available = offering(None, &[]);
    available.status = Status::Available {
        version: "1-1".into(),
    };
    let fake = Fake::new(&["demo.desktop"], &[("demo.desktop", VISIBLE)]);
    assert_eq!(resolve(&[available], &fake), None);
}

#[cfg(feature = "net")]
mod flatpak {
    use super::*;
    use crate::ident::FlatpakInstallation;

    fn offering(installation: FlatpakInstallation, text: &str) -> Offering {
        Offering::new(
            PackageKey::Flatpak {
                installation,
                remote: "flathub".parse().unwrap(),
                flatpak_ref: text.parse().unwrap(),
            },
            installed(),
            Listing::default(),
        )
    }

    #[test]
    fn a_flatpak_app_opens_by_its_ref_in_its_installation() {
        // Nothing is read for it.
        let none = Fake::new(&[], &[]);
        for installation in [FlatpakInstallation::User, FlatpakInstallation::System] {
            let reference = "app/org.example.Demo/x86_64/stable";
            let found = resolve(&[offering(installation, reference)], &none);
            assert_eq!(
                found,
                Some(LaunchTarget::flatpak(installation, reference.parse().unwrap()).unwrap())
            );
        }
    }

    #[test]
    fn a_flatpak_runtime_opens_nothing() {
        let none = Fake::new(&[], &[]);
        let runtime = offering(
            FlatpakInstallation::User,
            "runtime/org.example.Platform/x86_64/23.08",
        );
        assert_eq!(resolve(&[runtime], &none), None);
    }

    #[test]
    fn an_app_that_is_a_package_and_a_flatpak_opens_the_package_first() {
        let fake = Fake::new(&["demo.desktop"], &[("demo.desktop", VISIBLE)]);
        let flatpak = offering(
            FlatpakInstallation::User,
            "app/org.example.Demo/x86_64/stable",
        );
        let found = resolve(&[super::offering(None, &[]), flatpak], &fake);
        assert_eq!(found, Some(file("demo.desktop")));
    }
}

const COMPONENT: &str = "<component type=\"desktop-application\"><id>org.example.demo</id>\
    <name>Demo</name><summary>A public test app</summary><pkgname>demo</pkgname>\
    <launchable type=\"desktop-id\">demo-main.desktop</launchable></component>";

fn demo(snapshot: &Snapshot) -> &crate::catalog::snapshot::Item {
    snapshot
        .items
        .iter()
        .find(|item| item.name == "Demo")
        .unwrap()
}

#[test]
fn the_snapshot_carries_what_the_card_opens() {
    let snapshot = crate::ui::test_snapshot_of(COMPONENT, &[("demo".to_string(), true)]);
    assert!(
        demo(&snapshot).launch.is_none(),
        "nothing chosen before the pass"
    );
    let fake = Fake::new(
        &["demo-main.desktop", "demo-other.desktop"],
        &[
            ("demo-main.desktop", VISIBLE),
            ("demo-other.desktop", VISIBLE),
        ],
    );
    let snapshot = snapshot.with_launchers(&fake);
    let item = demo(&snapshot);
    assert_eq!(item.card, Card::Open);
    assert_eq!(item.launch, Some(file("demo-main.desktop")));
}

#[test]
fn an_item_that_is_not_installed_gets_nothing_to_open() {
    let fake = Fake::new(&["demo-main.desktop"], &[("demo-main.desktop", VISIBLE)]);
    let snapshot = crate::ui::test_snapshot_of(COMPONENT, &[("demo".to_string(), false)])
        .with_launchers(&fake);
    let item = demo(&snapshot);
    assert_eq!(item.card, Card::Install);
    assert_eq!(item.launch, None);
}

#[test]
fn a_terminal_app_in_the_snapshot_opens_nothing() {
    let fake = Fake::new(&["demo-main.desktop"], &[("demo-main.desktop", TERMINAL)]);
    let snapshot =
        crate::ui::test_snapshot_of(COMPONENT, &[("demo".to_string(), true)]).with_launchers(&fake);
    let item = demo(&snapshot);
    assert_eq!(item.card, Card::Open);
    assert_eq!(item.launch, None);
}

#[test]
fn the_real_lookup_reads_an_ordinary_file_of_the_applications_folder_only() {
    use crate::test_support::Scratch;
    let scratch = Scratch::new("launch-real");
    let apps = scratch.path().join("usr/share/applications");
    std::fs::create_dir_all(&apps).unwrap();
    std::fs::write(apps.join("ok.desktop"), VISIBLE).unwrap();
    std::fs::write(apps.join("big.desktop"), vec![b'#'; desktop::MAX_BYTES + 1]).unwrap();
    std::fs::create_dir(apps.join("folder.desktop")).unwrap();
    std::os::unix::fs::symlink(apps.join("ok.desktop"), apps.join("link.desktop")).unwrap();

    let real = SystemLaunchers {
        packages: LocalLaunchers::for_catalog(
            &SystemRoot::sandbox(scratch.path().to_path_buf()).unwrap(),
        ),
        applications: apps,
    };
    let read = |name: &str| real.entry(&name.parse().unwrap());
    assert!(read("ok.desktop").is_some_and(|entry| entry.launchable()));
    for name in [
        "big.desktop",
        "folder.desktop",
        "link.desktop",
        "absent.desktop",
    ] {
        assert!(read(name).is_none(), "{name}");
    }
}
