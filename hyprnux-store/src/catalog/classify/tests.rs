//! The rules one at a time, their order, and the reference cases of
//! `tests/fixtures/catalog/classify/cases.json`: real, public packages with
//! the signals the public data gives them.

use std::collections::BTreeSet;
use std::fs;

use serde::Deserialize;

use super::*;
use crate::catalog::appstream::{self, Origin};
use crate::catalog::desktop;
use crate::ident::FlatpakKind;
use crate::test_support::{catalog_root, fixtures_dir};

// The reference cases.

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Table {
    about: String,
    cases: Vec<Case>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Case {
    case: String,
    package: String,
    source: String,
    installed: Option<InstallReason>,
    editorial: Option<Kind>,
    appstream: Option<CaseAppStream>,
    desktop_files: Vec<String>,
    ships_usr_bin: bool,
    #[serde(default = "mapped")]
    mapped: bool,
    #[serde(default)]
    recorded: bool,
    kind: Kind,
    reason: String,
    why: String,
    evidence: String,
}

fn mapped() -> bool {
    true
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CaseAppStream {
    #[serde(rename = "type")]
    kind: String,
    id: String,
    #[serde(default)]
    extends: Vec<String>,
}

fn table() -> Vec<Case> {
    let path = fixtures_dir().join("catalog/classify/cases.json");
    serde_json::from_str::<Table>(&fs::read_to_string(path).unwrap())
        .unwrap()
        .cases
}

impl Case {
    fn signals(&self) -> Signals {
        let source = match self.source.as_str() {
            "pacman" => Source::Pacman,
            "aur" => Source::Aur,
            "flatpak-app" => Source::Flatpak(FlatpakKind::App),
            "flatpak-runtime" => Source::Flatpak(FlatpakKind::Runtime),
            "snap" => Source::Snap,
            other => panic!("{}: no source {other}", self.case),
        };
        let appstream = self.appstream.as_ref().map(|component| {
            let kind = ComponentKind::parse(Some(&component.kind));
            assert_ne!(
                kind,
                ComponentKind::Unknown,
                "{}: {}",
                self.case,
                component.kind
            );
            assert!(component.id.parse::<AppId>().is_ok(), "{}", self.case);
            AppStream {
                kind,
                extends: component
                    .extends
                    .iter()
                    .map(|id| id.parse().unwrap())
                    .collect(),
            }
        });
        Signals {
            editorial: self.editorial,
            appstream,
            source,
            installed: self.installed,
            desktop_files: self
                .desktop_files
                .iter()
                .map(|text| desktop::parse(text).unwrap())
                .collect(),
            ships_usr_bin: self.ships_usr_bin,
            debug_package: is_debug_package(&self.package),
            mapped: self.mapped,
        }
    }
}

#[test]
fn every_reference_case_is_classified_as_written() {
    for case in table() {
        let got = classify(&case.signals());
        assert_eq!(
            (got.kind, got.reason.id()),
            (case.kind, case.reason.as_str()),
            "{}: {}",
            case.case,
            case.why
        );
    }
}

#[test]
fn the_cases_cover_every_reason_and_every_kind() {
    let cases = table();
    assert!(cases.len() >= 30, "{} cases", cases.len());
    let known: BTreeSet<&str> = Reason::ALL.iter().map(|reason| reason.id()).collect();
    assert_eq!(known.len(), Reason::ALL.len(), "two reasons share an id");
    let covered: BTreeSet<&str> = cases.iter().map(|case| case.reason.as_str()).collect();
    assert_eq!(
        covered, known,
        "a reason with no case, or a case with an unknown reason"
    );
    for kind in [Kind::Application, Kind::Tool, Kind::System] {
        assert!(cases.iter().any(|case| case.kind == kind), "{kind:?}");
    }
}

#[test]
fn the_cases_say_where_their_signals_come_from() {
    let path = fixtures_dir().join("catalog/classify/cases.json");
    let about = serde_json::from_str::<Table>(&fs::read_to_string(path).unwrap())
        .unwrap()
        .about;
    assert!(
        about.contains("recorded"),
        "the file says what `recorded` means"
    );
    let cases = table();
    let names: BTreeSet<&str> = cases.iter().map(|case| case.case.as_str()).collect();
    assert_eq!(names.len(), cases.len(), "a case name is used twice");
    for case in &cases {
        assert!(
            !case.why.is_empty() && !case.evidence.is_empty(),
            "{}",
            case.case
        );
        // Each desktop text is one the reader accepts.
        for text in &case.desktop_files {
            assert!(desktop::parse(text).is_ok(), "{}", case.case);
        }
        // An editorial case is the only one that names an editorial kind.
        assert_eq!(
            case.editorial.is_some(),
            case.reason == "editorial",
            "{}",
            case.case
        );
    }
}

/// The cases marked `recorded` take their AppStream type from the recorded
/// data: the type, the id and the package must be what that data says.
#[test]
fn recorded_cases_match_the_recorded_appstream_data() {
    let root = catalog_root();
    let dir = root.swcatalog_xml_dir();
    let mut collections = Vec::new();
    for file in [
        dir.join("extra.xml.gz"),
        dir.join("multilib.xml.gz"),
        fixtures_dir().join("catalog/appstream/extra-kinds.xml.gz"),
    ] {
        let bytes = fs::read(file).unwrap();
        collections.push(appstream::parse(&bytes[..], &Origin::default()).unwrap());
    }
    let mut checked = 0;
    for case in table().iter().filter(|case| case.recorded) {
        let want = case.appstream.as_ref().expect(&case.case);
        let component = collections
            .iter()
            .flat_map(|collection| &collection.components)
            .find(|component| component.id.as_str() == want.id)
            .unwrap_or_else(|| panic!("{}: no component {}", case.case, want.id));
        assert_eq!(
            component.kind,
            ComponentKind::parse(Some(&want.kind)),
            "{}",
            case.case
        );
        assert!(
            component
                .packages
                .iter()
                .any(|name| name.as_str() == case.package),
            "{}",
            case.case
        );
        checked += 1;
    }
    assert!(checked >= 8, "{checked} recorded cases");
}

// The rules, one at a time.

fn parsed(text: &str) -> DesktopEntry {
    desktop::parse(text).unwrap()
}

/// A launcher the session lists.
fn window() -> DesktopEntry {
    parsed("[Desktop Entry]\nType=Application\nName=Demo\nExec=demo")
}

fn text_window() -> DesktopEntry {
    parsed("[Desktop Entry]\nType=Application\nName=Demo\nExec=demo\nTerminal=true")
}

fn hidden() -> DesktopEntry {
    parsed("[Desktop Entry]\nType=Application\nName=Demo\nExec=demo\nNoDisplay=true")
}

fn elsewhere() -> DesktopEntry {
    parsed("[Desktop Entry]\nType=Application\nName=Demo\nExec=demo\nOnlyShowIn=KDE;")
}

fn installed(source: Source, reason: InstallReason) -> Signals {
    Signals {
        installed: Some(reason),
        ..Signals::new(source)
    }
}

fn with_files(mut signals: Signals, files: &[DesktopEntry]) -> Signals {
    signals.desktop_files = files.to_vec();
    signals
}

fn of(signals: &Signals) -> (Kind, Reason) {
    let got = classify(signals);
    (got.kind, got.reason)
}

#[test]
fn editorial_comes_first_over_everything() {
    for kind in [Kind::Application, Kind::Tool, Kind::System] {
        for component in [ComponentKind::DesktopApplication, ComponentKind::Font] {
            let mut signals = Signals::appstream_only(component);
            signals.editorial = Some(kind);
            assert_eq!(of(&signals), (kind, Reason::Editorial));
        }
        let mut signals = installed(Source::Pacman, InstallReason::Explicit);
        signals.editorial = Some(kind);
        signals.debug_package = true;
        assert_eq!(of(&signals), (kind, Reason::Editorial));
    }
}

#[test]
fn appstream_decides_alone_when_there_is_a_component() {
    // Whatever the package's files say, the type counts, in rule order.
    let mut app = installed(Source::Pacman, InstallReason::Explicit);
    app.appstream = Some(AppStream {
        kind: ComponentKind::DesktopApplication,
        extends: Vec::new(),
    });
    app.desktop_files = vec![hidden(), text_window()];
    app.debug_package = true;
    assert_eq!(of(&app), (Kind::Application, Reason::AppStreamApplication));

    let mut console = app.clone();
    console.appstream.as_mut().unwrap().kind = ComponentKind::ConsoleApplication;
    console.desktop_files = vec![window()];
    assert_eq!(of(&console), (Kind::Tool, Reason::ConsoleApplication));

    let mut font = app.clone();
    font.appstream.as_mut().unwrap().kind = ComponentKind::Font;
    font.ships_usr_bin = true;
    assert_eq!(of(&font), (Kind::System, Reason::OtherAppStreamType));
}

#[test]
fn every_appstream_type_has_its_kind() {
    use ComponentKind::*;
    let all = [
        (
            DesktopApplication,
            Kind::Application,
            Reason::AppStreamApplication,
        ),
        (
            WebApplication,
            Kind::Application,
            Reason::AppStreamApplication,
        ),
        (Addon, Kind::System, Reason::Addon),
        (ConsoleApplication, Kind::Tool, Reason::ConsoleApplication),
        (Runtime, Kind::System, Reason::OtherAppStreamType),
        (Font, Kind::System, Reason::OtherAppStreamType),
        (Codec, Kind::System, Reason::OtherAppStreamType),
        (InputMethod, Kind::System, Reason::OtherAppStreamType),
        (Firmware, Kind::System, Reason::OtherAppStreamType),
        (Driver, Kind::System, Reason::OtherAppStreamType),
        (Localization, Kind::System, Reason::OtherAppStreamType),
        (Service, Kind::System, Reason::OtherAppStreamType),
        (Repository, Kind::System, Reason::OtherAppStreamType),
        (OperatingSystem, Kind::System, Reason::OtherAppStreamType),
        (IconTheme, Kind::System, Reason::OtherAppStreamType),
        (Generic, Kind::System, Reason::OtherAppStreamType),
        (Unknown, Kind::System, Reason::OtherAppStreamType),
    ];
    for (component, kind, reason) in all {
        assert_eq!(of(&Signals::appstream_only(component)), (kind, reason));
        assert_eq!(component.catalog_kind(), kind, "{component:?}");
    }
}

#[test]
fn an_addon_with_no_host_is_still_a_system_component() {
    let mut signals = Signals::appstream_only(ComponentKind::Addon);
    assert_eq!(of(&signals), (Kind::System, Reason::Addon));
    signals.appstream.as_mut().unwrap().extends = vec!["org.pwmt.zathura".parse().unwrap()];
    assert_eq!(of(&signals), (Kind::System, Reason::Addon));
}

#[test]
fn a_terminal_launcher_makes_an_installed_package_a_tool() {
    for reason in [InstallReason::Explicit, InstallReason::Dependency] {
        let signals = with_files(installed(Source::Pacman, reason), &[text_window()]);
        assert_eq!(of(&signals), (Kind::Tool, Reason::TerminalDesktopFile));
    }
    // One terminal launcher among graphical ones: not an app.
    let mixed = with_files(
        installed(Source::Pacman, InstallReason::Explicit),
        &[window(), text_window()],
    );
    assert_eq!(of(&mixed), (Kind::Tool, Reason::TerminalDesktopFile));
    // A hidden or other-desktop terminal launcher is none.
    for entry in [
        parsed("[Desktop Entry]\nType=Application\nName=D\nExec=d\nTerminal=true\nNoDisplay=true"),
        parsed(
            "[Desktop Entry]\nType=Application\nName=D\nExec=d\nTerminal=true\nOnlyShowIn=GNOME;",
        ),
        parsed("[Desktop Entry]\nType=Application\nName=D\nExec=d\nTerminal=true\nHidden=true"),
    ] {
        let signals = with_files(installed(Source::Pacman, InstallReason::Explicit), &[entry]);
        assert_eq!(of(&signals), (Kind::System, Reason::OtherSystemComponent));
    }
    // Not installed: rule 4 does not apply.
    let signals = with_files(Signals::new(Source::Pacman), &[text_window()]);
    assert_eq!(of(&signals), (Kind::System, Reason::OtherSystemComponent));
}

#[test]
fn binaries_without_a_desktop_file_make_a_package_installed_on_purpose_a_tool() {
    let mut explicit = installed(Source::Pacman, InstallReason::Explicit);
    explicit.ships_usr_bin = true;
    assert_eq!(
        of(&explicit),
        (Kind::Tool, Reason::BinariesWithoutDesktopFile)
    );

    // Installed as something else needs it: not chosen, so not a tool.
    let mut dependency = installed(Source::Pacman, InstallReason::Dependency);
    dependency.ships_usr_bin = true;
    assert_eq!(
        of(&dependency),
        (Kind::System, Reason::OtherSystemComponent)
    );

    // Not installed, or nothing in `/usr/bin`.
    let mut absent = Signals::new(Source::Pacman);
    absent.ships_usr_bin = true;
    assert_eq!(of(&absent), (Kind::System, Reason::OtherSystemComponent));
    let empty = installed(Source::Pacman, InstallReason::Explicit);
    assert_eq!(of(&empty), (Kind::System, Reason::OtherSystemComponent));

    // Any desktop file at all, even a hidden one, ends the clause.
    for entry in [hidden(), elsewhere()] {
        let mut signals = with_files(explicit.clone(), &[entry]);
        signals.ships_usr_bin = true;
        assert_eq!(of(&signals), (Kind::System, Reason::OtherSystemComponent));
    }
}

#[test]
fn a_launchable_desktop_file_makes_an_installed_package_an_application() {
    for reason in [InstallReason::Explicit, InstallReason::Dependency] {
        let signals = with_files(installed(Source::Pacman, reason), &[window()]);
        assert_eq!(
            of(&signals),
            (Kind::Application, Reason::LaunchableDesktopFile)
        );
    }
    // One launchable entry among hidden ones is enough.
    let some = with_files(
        installed(Source::Pacman, InstallReason::Explicit),
        &[hidden(), elsewhere(), window()],
    );
    assert_eq!(
        of(&some),
        (Kind::Application, Reason::LaunchableDesktopFile)
    );
    // None launchable, or not installed.
    let none = with_files(
        installed(Source::Pacman, InstallReason::Explicit),
        &[hidden(), elsewhere()],
    );
    assert_eq!(of(&none), (Kind::System, Reason::OtherSystemComponent));
    let absent = with_files(Signals::new(Source::Pacman), &[window()]);
    assert_eq!(of(&absent), (Kind::System, Reason::OtherSystemComponent));
}

#[test]
fn a_debug_package_is_skipped_before_the_rules_that_would_list_it() {
    for source in [Source::Pacman, Source::Aur, Source::Snap] {
        for state in [None, Some(InstallReason::Explicit)] {
            let mut signals = with_files(Signals::new(source), &[window(), text_window()]);
            signals.installed = state;
            signals.ships_usr_bin = true;
            signals.mapped = false;
            signals.debug_package = true;
            assert_eq!(of(&signals), (Kind::System, Reason::DebugPackage));
        }
    }
}

#[test]
fn debug_packages_are_told_by_their_name() {
    for (name, debug) in [
        ("firefox-debug", true),
        ("yay-debug", true),
        ("a-debug", true),
        ("-debug", false),
        ("debug", false),
        ("firefox-debugger", false),
        ("firefox-debug-tools", false),
        ("firefox", false),
        ("", false),
    ] {
        assert_eq!(is_debug_package(name), debug, "{name:?}");
    }
}

#[test]
fn a_flatpak_app_is_an_app_and_a_runtime_is_not() {
    let app = Signals::new(Source::Flatpak(FlatpakKind::App));
    assert_eq!(of(&app), (Kind::Application, Reason::FlatpakApp));
    let mut installed_app = app.clone();
    installed_app.installed = Some(InstallReason::Explicit);
    assert_eq!(of(&installed_app), (Kind::Application, Reason::FlatpakApp));
    let runtime = Signals::new(Source::Flatpak(FlatpakKind::Runtime));
    assert_eq!(of(&runtime), (Kind::System, Reason::OtherSystemComponent));
    // The runtime's AppStream type is what lists it, when there is one.
    let mut typed = Signals::appstream_only(ComponentKind::Runtime);
    typed.source = Source::Flatpak(FlatpakKind::Runtime);
    assert_eq!(of(&typed), (Kind::System, Reason::OtherAppStreamType));
}

#[test]
fn a_snap_needs_a_launchable_desktop_file() {
    let snap = Signals::new(Source::Snap);
    assert_eq!(of(&snap), (Kind::System, Reason::OtherSystemComponent));
    let with = with_files(snap.clone(), &[window()]);
    assert_eq!(of(&with), (Kind::Application, Reason::SnapWithDesktopFile));
    let hidden_only = with_files(snap.clone(), &[hidden()]);
    assert_eq!(
        of(&hidden_only),
        (Kind::System, Reason::OtherSystemComponent)
    );
    // Installed, the snap's own rule still says it, before the launcher's.
    let installed_snap = with_files(
        installed(Source::Snap, InstallReason::Explicit),
        &[window()],
    );
    assert_eq!(
        of(&installed_snap),
        (Kind::Application, Reason::SnapWithDesktopFile)
    );
    let installed_flatpak = with_files(
        installed(Source::Flatpak(FlatpakKind::App), InstallReason::Explicit),
        &[window()],
    );
    assert_eq!(
        of(&installed_flatpak),
        (Kind::Application, Reason::FlatpakApp)
    );
    // A snap that opens a text window is no app.
    let text = with_files(snap, &[text_window()]);
    assert_eq!(of(&text), (Kind::System, Reason::OtherSystemComponent));
}

#[test]
fn an_unmapped_aur_package_is_a_community_app_until_it_is_installed() {
    let mut aur = Signals::new(Source::Aur);
    aur.mapped = false;
    assert_eq!(
        of(&aur),
        (Kind::Application, Reason::UnmappedCommunityPackage)
    );
    // Mapped to something: nothing says it is an app.
    aur.mapped = true;
    assert_eq!(of(&aur), (Kind::System, Reason::OtherSystemComponent));
    // Installed: sorted again by what it ships.
    let mut installed = installed(Source::Aur, InstallReason::Explicit);
    installed.mapped = false;
    assert_eq!(of(&installed), (Kind::System, Reason::OtherSystemComponent));
    installed.ships_usr_bin = true;
    assert_eq!(
        of(&installed),
        (Kind::Tool, Reason::BinariesWithoutDesktopFile)
    );
    let installed = with_files(installed, &[window()]);
    assert_eq!(
        of(&installed),
        (Kind::Application, Reason::LaunchableDesktopFile)
    );
    // Only AUR has the rule.
    let mut pacman = Signals::new(Source::Pacman);
    pacman.mapped = false;
    assert_eq!(of(&pacman), (Kind::System, Reason::OtherSystemComponent));
}

#[test]
fn nothing_known_is_a_system_component() {
    for source in [
        Source::Pacman,
        Source::Aur,
        Source::Flatpak(FlatpakKind::Runtime),
        Source::Snap,
    ] {
        let mut signals = Signals::new(source);
        assert_eq!(of(&signals), (Kind::System, Reason::OtherSystemComponent));
        signals.installed = Some(InstallReason::Dependency);
        assert_eq!(of(&signals), (Kind::System, Reason::OtherSystemComponent));
    }
}

// The reasons' sentences.

#[test]
fn every_reason_has_a_sentence_in_both_languages() {
    use crate::i18n::I18n;
    let en = I18n::builtin_for("en");
    let fr = I18n::builtin_for("fr");
    let mut seen = BTreeSet::new();
    for reason in Reason::ALL {
        let (en, fr) = (reason.text(&en), reason.text(&fr));
        assert!(!en.starts_with("store."), "{reason:?} has no English text");
        assert!(!fr.starts_with("store."), "{reason:?} has no French text");
        assert_ne!(en, fr, "{reason:?}");
        assert!(seen.insert(en), "{reason:?} says what another reason says");
        // Each one is an Advanced sentence, named after its rule.
        let path = reason.key().path();
        assert!(path.starts_with("store.catalog.advanced.sorted."), "{path}");
        assert!(path.ends_with(reason.id()), "{path}");
    }
    assert_eq!(
        Reason::OtherSystemComponent.text(&fr),
        "Classé automatiquement\u{a0}: aucune fenêtre à ouvrir"
    );
}

#[test]
fn reason_ids_are_unique_and_snake_case() {
    let mut seen = BTreeSet::new();
    for reason in Reason::ALL {
        let id = reason.id();
        assert!(seen.insert(id), "{id} names two reasons");
        let snake = !id.is_empty()
            && !id.starts_with('_')
            && !id.ends_with('_')
            && !id.contains("__")
            && id.chars().all(|c| c.is_ascii_lowercase() || c == '_');
        assert!(snake, "{id} is not snake_case");
    }
    assert_eq!(seen.len(), Reason::ALL.len());
}
