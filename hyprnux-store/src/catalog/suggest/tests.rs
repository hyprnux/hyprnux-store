//! Hand-made apps in the shape the build gives them: a catalog app holds a
//! pacman offer, a Flathub app Flathub's offers only.

use super::*;
use crate::catalog::appstream::ComponentKind;
use crate::catalog::classify::Reason;
use crate::catalog::{App, Kind, Listing, Localized, Offering, Status};

fn listing(name: &str) -> Listing {
    Listing {
        name: Localized::untranslated(name.to_string()),
        ..Listing::default()
    }
}

fn entry(id: &str, keys: Vec<PackageKey>, name: &str, upstreams: &[&str]) -> Entry {
    let offerings = keys
        .into_iter()
        .map(|key| {
            Offering::new(
                key,
                Status::Available {
                    version: String::new(),
                },
                listing(name),
            )
        })
        .collect();
    Entry::App(AppEntry {
        app: App::new(id.parse().unwrap(), [], Kind::Application, offerings).unwrap(),
        reason: Reason::AppStreamApplication,
        component_kind: ComponentKind::DesktopApplication,
        stock_icon: None,
        cached_icons: None,
        install_date: None,
        license: None,
        updated_at: None,
        upstreams: upstreams.iter().map(|url| url.to_string()).collect(),
        provides: Vec::new(),
    })
}

fn pacman(name: &str) -> PackageKey {
    PackageKey::Pacman {
        repo: Some("extra".parse().unwrap()),
        name: name.parse().unwrap(),
    }
}

fn flatpak(remote: &str, id: &str) -> PackageKey {
    PackageKey::Flatpak {
        installation: crate::ident::FlatpakInstallation::User,
        remote: remote.parse().unwrap(),
        flatpak_ref: format!("app/{id}/x86_64/stable").parse().unwrap(),
    }
}

fn catalog_app(id: &str, package: &str, name: &str, upstreams: &[&str]) -> Entry {
    entry(id, vec![pacman(package)], name, upstreams)
}

fn flathub_app(id: &str, name: &str, upstreams: &[&str]) -> Entry {
    entry(id, vec![flatpak("flathub", id)], name, upstreams)
}

fn pairs(suggestions: &Suggestions) -> Vec<(String, String)> {
    suggestions
        .pairs()
        .iter()
        .map(|pair| (pair.catalog.to_string(), pair.flathub.to_string()))
        .collect()
}

/// Arch's `discord.desktop` and Flathub's Discord, were no alias there: the
/// same name and homepage (written differently) make a suggestion.
fn discord() -> Vec<Entry> {
    vec![
        catalog_app(
            "discord.desktop",
            "discord",
            "Discord",
            &["https://discord.com/"],
        ),
        flathub_app(
            "com.discordapp.Discord",
            "discord",
            &["https://Discord.com"],
        ),
    ]
}

#[test]
fn the_same_name_and_upstream_is_suggested_both_ways_and_merges_nothing() {
    let entries = discord();
    let suggestions = Suggestions::of(&entries);
    assert_eq!(
        pairs(&suggestions),
        [(
            "discord.desktop".to_string(),
            "com.discordapp.Discord".to_string()
        )]
    );
    assert_eq!(suggestions.len(), 1);
    let catalog: AppId = "discord.desktop".parse().unwrap();
    let flathub: AppId = "com.discordapp.Discord".parse().unwrap();
    assert_eq!(suggestions.other(&catalog), Some(&flathub));
    assert_eq!(suggestions.other(&flathub), Some(&catalog));
    // Nothing is applied: the entries are read only.
    assert_eq!(entries, discord());
}

#[test]
fn the_name_alone_or_the_upstream_alone_is_no_suggestion() {
    let name_only = vec![
        catalog_app(
            "org.example.Notes",
            "notes",
            "Notes",
            &["https://a.example/"],
        ),
        flathub_app("org.other.Notes", "Notes", &["https://b.example/"]),
    ];
    assert_eq!(Suggestions::of(&name_only).len(), 0);
    let upstream_only = vec![
        catalog_app(
            "org.example.Notes",
            "notes",
            "Notes",
            &["https://a.example/"],
        ),
        flathub_app("org.example.Jotter", "Jotter", &["https://a.example"]),
    ];
    assert_eq!(Suggestions::of(&upstream_only).len(), 0);
    // No upstream at all: nothing to compare.
    let none = vec![
        catalog_app("org.example.Notes", "notes", "Notes", &[]),
        flathub_app("org.other.Notes", "Notes", &[]),
    ];
    assert_eq!(Suggestions::of(&none).len(), 0);
}

#[test]
fn a_joined_pair_is_never_suggested() {
    // The catalog app already holds a Flathub offer: joined, not paired
    // with another Flathub app of its name.
    let entries = vec![
        entry(
            "discord.desktop",
            vec![
                pacman("discord"),
                flatpak("flathub", "com.discordapp.Discord"),
            ],
            "Discord",
            &["https://discord.com/"],
        ),
        flathub_app(
            "com.discordapp.DiscordCanary",
            "Discord",
            &["https://discord.com"],
        ),
    ];
    assert_eq!(Suggestions::of(&entries).len(), 0);
}

#[test]
fn another_remotes_app_is_never_paired() {
    let entries = vec![
        catalog_app(
            "discord.desktop",
            "discord",
            "Discord",
            &["https://discord.com/"],
        ),
        entry(
            "com.discordapp.Discord",
            vec![flatpak("elsewhere", "com.discordapp.Discord")],
            "Discord",
            &["https://discord.com/"],
        ),
    ];
    assert_eq!(Suggestions::of(&entries).len(), 0);
}

#[test]
fn a_never_joined_pair_is_never_suggested() {
    // Chromium and Chrome with a made-up shared name and homepage: the
    // guard holds; without it they would be paired.
    let entries = vec![
        catalog_app(
            "chromium.desktop",
            "chromium",
            "Browser",
            &["https://www.chromium.org/"],
        ),
        flathub_app(
            "com.google.Chrome",
            "Browser",
            &["https://www.chromium.org"],
        ),
    ];
    assert_eq!(Suggestions::of(&entries).len(), 0);
    assert_eq!(Suggestions::with_guard(&entries, &[]).len(), 1);
}

#[test]
fn the_suggestions_do_not_depend_on_the_order_of_the_entries() {
    let mut entries = discord();
    entries.extend([
        catalog_app(
            "org.example.Notes",
            "notes",
            "Notes",
            &["https://notes.example/"],
        ),
        catalog_app(
            "org.example.Notes2",
            "notes2",
            "notes",
            &["https://notes.example"],
        ),
        flathub_app("org.flathub.Notes", "Notes!", &["https://notes.example/"]),
    ]);
    let first = Suggestions::of(&entries);
    assert_eq!(
        pairs(&first),
        [
            (
                "discord.desktop".to_string(),
                "com.discordapp.Discord".to_string()
            ),
            (
                "org.example.Notes".to_string(),
                "org.flathub.Notes".to_string()
            ),
            (
                "org.example.Notes2".to_string(),
                "org.flathub.Notes".to_string()
            ),
        ]
    );
    // Every rotation and its reverse: the same suggestions.
    for turn in 0..entries.len() {
        let mut turned = entries.clone();
        turned.rotate_left(turn);
        assert_eq!(Suggestions::of(&turned), first, "rotated {turn}");
        turned.reverse();
        assert_eq!(Suggestions::of(&turned), first, "reversed {turn}");
    }
    // The Flathub app of two pairs names the first one's app.
    let flathub: AppId = "org.flathub.Notes".parse().unwrap();
    assert_eq!(first.other(&flathub).unwrap().as_str(), "org.example.Notes");
}

#[test]
fn names_are_compared_folded_letters_and_digits_only() {
    assert_eq!(normalized_name("Visual Studio Code"), "visualstudiocode");
    assert_eq!(normalized_name("visual-studio-code"), "visualstudiocode");
    assert_eq!(normalized_name("Écrivain 2"), "ecrivain2");
    assert_eq!(normalized_name("  -- "), "");
}
