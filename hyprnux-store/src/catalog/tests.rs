//! The model end to end: Firefox from three sources, serialized to the
//! golden JSON in `golden/firefox.json`.

use super::*;
use crate::backend::types::InstallReason;
use crate::ident::{AppId, FlatpakInstallation, SourceId};

const GOLDEN: &str = include_str!("golden/firefox.json");

fn lang(text: &str) -> Option<Lang> {
    Some(text.parse().unwrap())
}

fn id(text: &str) -> AppId {
    text.parse().unwrap()
}

/// What the Arch AppStream data says of Firefox (`tests/fixtures/catalog/`).
fn arch_listing() -> Listing {
    Listing {
        component: Some(id("org.mozilla.firefox")),
        name: Localized::untranslated("Firefox".into()),
        summary: Localized::untranslated("Fast, Private & Safe Web Browser".into()),
        description: Localized::untranslated(vec![Block::Paragraph(
            "When it comes to your life online, you have a choice: accept the factory settings \
             or put your privacy first."
                .into(),
        )]),
        developer: Localized::untranslated("Mozilla".into()),
        license: Some("MPL-2.0".into()),
        categories: vec!["Network".into(), "WebBrowser".into()],
        keywords: Localized::untranslated(vec!["mozilla".into(), "internet".into(), "web".into()])
            .with(
                lang("fr"),
                vec!["Internet".into(), "WWW".into(), "Navigateur".into()],
            ),
        screenshots: Vec::new(),
        launchables: Vec::new(),
    }
}

fn firefox_offerings() -> Vec<Offering> {
    let pacman = Offering {
        key: PackageKey::Pacman {
            repo: Some("extra".parse().unwrap()),
            name: "firefox".parse().unwrap(),
        },
        status: Status::Installed {
            version: "156.0.1-1".into(),
            reason: InstallReason::Explicit,
            offered: Some("156.0.1-1".into()),
            update: false,
        },
        download_bytes: Some(88_960_503),
        siblings: Vec::new(),
        listing: arch_listing(),
    };
    let flatpak = Offering::new(
        PackageKey::Flatpak {
            installation: FlatpakInstallation::User,
            remote: "flathub".parse().unwrap(),
            flatpak_ref: "app/org.mozilla.firefox/x86_64/stable".parse().unwrap(),
        },
        Status::Available {
            version: "156.0.1".into(),
        },
        Listing {
            summary: Localized::untranslated("Fast, Private & Safe Web Browser".into())
                .with(lang("fr"), "Navigateur web rapide, privé et sûr".into()),
            ..arch_listing()
        },
    );
    let snap = Offering::new(
        PackageKey::Snap {
            name: "firefox".parse().unwrap(),
        },
        Status::Available {
            version: "156.0.1-1".into(),
        },
        Listing {
            name: Localized::untranslated("firefox".into()),
            summary: Localized::untranslated("Mozilla Firefox web browser".into()),
            ..Listing::default()
        },
    );
    vec![snap, pacman, flatpak]
}

fn firefox() -> App {
    App::new(
        id("org.mozilla.firefox"),
        [id("firefox.desktop")],
        Kind::Application,
        firefox_offerings(),
    )
    .unwrap()
}

#[test]
fn firefox_from_three_sources_serializes_to_the_golden_json() {
    let json = serde_json::to_string_pretty(&firefox()).unwrap() + "\n";
    assert_eq!(
        json, GOLDEN,
        "the App JSON changed; if on purpose, put this in src/catalog/golden/firefox.json:\n{json}"
    );
}

#[test]
fn the_golden_json_reads_back_to_the_same_app() {
    let app: App = serde_json::from_str(GOLDEN).unwrap();
    assert_eq!(app, firefox());
}

#[test]
fn the_grouping_does_not_depend_on_the_input_order() {
    let mut reversed = firefox_offerings();
    reversed.reverse();
    let other = App::new(
        id("org.mozilla.firefox"),
        [
            id("firefox.desktop"),
            id("org.mozilla.firefox"),
            id("firefox.desktop"),
        ],
        Kind::Application,
        reversed,
    )
    .unwrap();
    assert_eq!(other, firefox());
    let sources: Vec<SourceId> = other.offerings().iter().map(Offering::source).collect();
    assert_eq!(
        sources,
        [SourceId::Pacman, SourceId::Flatpak, SourceId::Snap]
    );
    assert_eq!(other.aliases(), [id("firefox.desktop")]);
}

#[test]
fn the_main_button_follows_the_installed_pacman_package() {
    let app = firefox();
    let order = SourceOrder::default();
    assert_eq!(app.kind(), Kind::Application);
    assert!(app.is_installed());
    assert_eq!(app.installed().count(), 1);
    assert_eq!(
        app.main_offering(None, &order, None).source(),
        SourceId::Pacman
    );
    // Installed wins over a recommendation.
    let recommended = app.main_offering(Some(SourceId::Flatpak), &order, None);
    assert_eq!(recommended.source(), SourceId::Pacman);
    assert_eq!(
        recommended.key.repo_pkg().unwrap().to_string(),
        "extra/firefox"
    );

    // Not installed: the recommendation, else the order; Snap only alone.
    let mut offerings = firefox_offerings();
    offerings.retain(|offering| !offering.is_installed());
    let app = App::new(app.id().clone(), [], Kind::Application, offerings).unwrap();
    assert!(!app.is_installed());
    assert_eq!(
        app.main_offering(None, &order, None).source(),
        SourceId::Flatpak
    );
    let (snap_first, ignored) = SourceOrder::new([SourceId::Snap]);
    assert_eq!(ignored, [SourceId::Snap]);
    assert_eq!(
        app.main_offering(None, &snap_first, None).source(),
        SourceId::Flatpak
    );
}

#[test]
fn an_app_needs_offerings_each_once() {
    let firefox_id = id("org.mozilla.firefox");
    assert_eq!(
        App::new(firefox_id.clone(), [], Kind::Application, Vec::new()),
        Err(AppError::NoOffering)
    );
    let mut twice = firefox_offerings();
    twice.push(twice[1].clone());
    assert!(matches!(
        App::new(firefox_id, [], Kind::Application, twice),
        Err(AppError::DuplicateOffering(_))
    ));
    let unknown = GOLDEN.replace(
        r#""kind": "application","#,
        r#""kind": "application", "x": 1,"#,
    );
    assert_ne!(unknown, GOLDEN);
    assert!(serde_json::from_str::<App>(&unknown).is_err());
}

#[test]
fn a_listing_reads_in_the_person_s_language_with_fallback() {
    let app = firefox();
    let flathub = &app.offerings()[1].listing;
    let summary = |tag: &str| flathub.summary.get(&tag.parse().unwrap()).unwrap().as_str();
    assert_eq!(summary("fr-CA"), "Navigateur web rapide, privé et sûr");
    assert_eq!(summary("de"), "Fast, Private & Safe Web Browser");
    assert!(!Kind::Application.is_system() && Kind::System.is_system());
}
