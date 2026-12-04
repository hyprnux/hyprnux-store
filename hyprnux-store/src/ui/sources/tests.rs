//! What the Sources screen says, without a window: Basic is short, plain
//! and names no other manager; Advanced adds the three it does not add,
//! each with its reason.

use super::*;
use crate::i18n::wording;

/// The page with everything Basic can show: the sources found, Flatpak to
/// add with its failure, Settings there with a note.
fn full(level: Level, busy: bool) -> Page {
    Page {
        present: Some(vec![SourceId::Pacman, SourceId::Aur, SourceId::Flatpak]),
        flatpak: Some(AddFlatpak {
            button: keys::WELCOME_FLATPAK_ENABLE,
            busy: busy.then_some(keys::WELCOME_FLATPAK_INSTALLING),
            failed: Some(keys::WELCOME_FLATPAK_NOT_INSTALLED),
        }),
        settings: true,
        note: Some(SettingsNote::StillOpen),
        level,
    }
}

/// Words as `--check-locales` counts them.
fn words(text: &str) -> usize {
    text.split_whitespace()
        .filter(|token| token.chars().any(char::is_alphanumeric))
        .count()
}

const OTHERS: [&str; 3] = ["Snap", "apt", "AppImage"];

#[test]
fn basic_is_short_plain_and_names_no_other_manager() {
    for tag in ["fr", "en"] {
        let i18n = I18n::builtin_for(tag);
        let mut pages = vec![full(Level::Basic, false), full(Level::Basic, true)];
        pages.push(Page {
            present: None,
            flatpak: None,
            settings: false,
            note: Some(SettingsNote::Failed),
            level: Level::Basic,
        });
        pages.push(Page {
            present: Some(Vec::new()),
            ..pages[2].clone()
        });
        for page in &pages {
            let texts = Texts::of(page, &i18n);
            assert!(
                texts.others.is_none() && texts.add_detail.is_none(),
                "{tag}"
            );
            for text in texts.all() {
                assert!(words(text) <= 12, "{tag}: {text}");
                assert!(!text.contains('\''), "{tag}: {text}");
                assert!(wording::forbidden_words(text).is_empty(), "{tag}: {text}");
                for other in OTHERS {
                    let named = text
                        .split(|c: char| !c.is_alphanumeric())
                        .any(|word| word == other);
                    assert!(!named, "{tag}: {text}");
                }
            }
        }
    }
}

#[test]
fn advanced_gives_the_three_others_each_with_its_reason() {
    for tag in ["fr", "en"] {
        let i18n = I18n::builtin_for(tag);
        let texts = Texts::of(&full(Level::Advanced, false), &i18n);
        let (_, reasons) = texts.others.clone().expect("Advanced has the others");
        assert_eq!(reasons.len(), 3, "{tag}");
        for (reason, other) in reasons.iter().zip(OTHERS) {
            assert!(reason.starts_with(other), "{tag}: {reason}");
            let (_, why) = reason.split_once(':').expect("a reason after the name");
            assert!(words(why) >= 1, "{tag}: {reason}");
        }
        assert!(texts.add_detail.is_some(), "{tag}: what the install does");
        // The rest of the screen is Basic's.
        let basic = Texts::of(&full(Level::Basic, false), &i18n);
        assert_eq!(texts.present, basic.present);
        assert_eq!(texts.hint, basic.hint);
    }
}

#[test]
fn the_screen_says_what_is_there_and_what_can_be_added() {
    let i18n = I18n::builtin_for("en");
    let texts = Texts::of(&full(Level::Basic, false), &i18n);
    assert_eq!(
        texts.present,
        ["System apps (pacman)", "Community", "Flatpak"]
    );
    assert_eq!(texts.add_title, "Add a source");
    assert_eq!(texts.add_button.as_deref(), Some("Turn on Flatpak"));
    assert_eq!(texts.hint, "To choose your sources: Settings › Sources");
    assert_eq!(texts.manage.as_deref(), Some("Manage sources"));

    let fr = I18n::builtin_for("fr");
    let nothing = Page {
        present: None,
        flatpak: None,
        settings: false,
        note: None,
        level: Level::Basic,
    };
    let texts = Texts::of(&nothing, &fr);
    assert_eq!(texts.present, ["Recherche des sources…"]);
    assert_eq!(texts.add_title, "Ajouter une source");
    assert_eq!(texts.add_line, "Rien à ajouter pour l’instant.");
    assert_eq!(texts.add_button, None);
    // No Settings: no button, the plain text stays.
    assert_eq!(texts.manage, None);
    // French typography: a no-break space before the colon.
    assert_eq!(
        texts.hint,
        "Pour choisir vos sources\u{a0}: Réglages › Sources"
    );
}
