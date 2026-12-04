//! The Flathub card, read as a person reads it: what it says in both
//! languages and both levels, and what its buttons and Escape can send. The
//! card never adds anything itself; these tests hold that the only message
//! that can add is the main button's, and that nothing is sent before a
//! press.

use hyprnux_ui::theme::HyprnuxTheme;
use iced_test::Simulator;

use super::*;
use crate::i18n::wording::{forbidden_words, promise_words};
use crate::ui::shortcuts::MainScreen;

const SIZE: iced::Size = iced::Size::new(900.0, 700.0);

fn simulate<'a>(
    card: &FlathubCard,
    look: Look,
    i18n: &I18n,
    theme: &HyprnuxTheme,
) -> Simulator<'a, FlathubMsg> {
    Simulator::with_size(
        iced::Settings::default(),
        SIZE,
        view_with(card, look, i18n, theme),
    )
}

fn standard() -> FlathubCard {
    FlathubCard::new(CardVariant::Standard, None)
}

fn advanced() -> Look {
    Look {
        level: Level::Advanced,
    }
}

/// The messages a press on `text` sends, on a card drawn as `look`.
fn pressed(card: &FlathubCard, look: Look, text: &str) -> Vec<FlathubMsg> {
    let (i18n, theme) = (I18n::builtin_for("en"), HyprnuxTheme::new(false));
    let mut ui = simulate(card, look, &i18n, &theme);
    let _ = ui.click(text);
    ui.into_messages().collect()
}

/// Every card the app can draw: the four cards, each edition's note, and
/// the states of an add.
fn every_card() -> Vec<FlathubCard> {
    let mut cards = Vec::new();
    for variant in [
        CardVariant::Standard,
        CardVariant::SystemOnly,
        CardVariant::NoFlatpak,
        CardVariant::FlatpakInstalled,
    ] {
        for note in [
            None,
            Some(EditionNote::Pro7),
            Some(EditionNote::Enterprise30),
        ] {
            for (busy, failed) in [(false, false), (true, false), (false, true)] {
                cards.push(FlathubCard {
                    variant,
                    edition_note: note,
                    busy,
                    failed,
                });
            }
        }
    }
    cards
}

fn every_look() -> Vec<Look> {
    [Level::Basic, Level::Advanced]
        .into_iter()
        .map(|level| Look { level })
        .collect()
}

#[test]
fn the_card_opens_with_nothing_under_way() {
    let card = FlathubCard::new(CardVariant::Standard, None);
    assert!(!card.busy && !card.failed);
}

#[test]
fn nothing_is_sent_before_a_press() {
    // The card never acts alone: drawing it, in any state, sends no message.
    let (i18n, theme) = (I18n::builtin_for("en"), HyprnuxTheme::new(false));
    for card in every_card() {
        for look in every_look() {
            let ui = simulate(&card, look, &i18n, &theme);
            assert_eq!(ui.into_messages().count(), 0, "{card:?} {look:?}");
        }
    }
}

#[test]
fn only_the_main_button_asks_to_add() {
    let i18n = I18n::builtin_for("en");
    let add = i18n.t(keys::WELCOME_FLATHUB_ADD);
    let sent = pressed(&standard(), Look::default(), &add);
    assert!(matches!(sent.as_slice(), [FlathubMsg::Add]), "{sent:?}");
    // No other text of the card, the other button included, asks to add.
    let texts = Texts::of(&standard(), advanced(), &i18n);
    for text in texts.all().into_iter().filter(|text| *text != add) {
        let sent = pressed(&standard(), advanced(), text);
        assert!(
            !sent.iter().any(|m| matches!(m, FlathubMsg::Add)),
            "{text:?}: {sent:?}"
        );
    }
}

#[test]
fn not_now_is_a_kept_no_and_not_a_dismiss() {
    let i18n = I18n::builtin_for("en");
    let sent = pressed(
        &standard(),
        Look::default(),
        &i18n.t(keys::WELCOME_FLATHUB_NOT_NOW),
    );
    assert!(matches!(sent.as_slice(), [FlathubMsg::NotNow]), "{sent:?}");
}

#[test]
fn escape_is_a_dismiss_and_no_other_shortcut_is_the_card_s() {
    let escape = iced::keyboard::Key::Named(iced::keyboard::key::Named::Escape);
    let shortcut = Shortcut::of(
        &escape,
        iced::keyboard::key::Physical::Code(iced::keyboard::key::Code::Escape),
        iced::keyboard::Modifiers::empty(),
    )
    .expect("Escape is a shortcut");
    assert!(matches!(key(shortcut), Some(FlathubMsg::Dismiss)));
    for other in [
        Shortcut::FocusSearch,
        Shortcut::Back,
        Shortcut::Forward,
        Shortcut::Open(MainScreen::Discover),
        Shortcut::Open(MainScreen::Updates),
        Shortcut::Open(MainScreen::Installed),
    ] {
        assert!(key(other).is_none(), "{other:?}");
    }
}

#[test]
fn the_card_says_flathub_s_apps_are_not_reviewed() {
    for tag in ["en", "fr"] {
        let i18n = I18n::builtin_for(tag);
        let theme = HyprnuxTheme::new(false);
        let said = i18n.t(keys::WELCOME_FLATHUB_UNREVIEWED);
        assert!(!said.is_empty());
        for card in every_card() {
            for look in every_look() {
                assert_eq!(Texts::of(&card, look, &i18n).unreviewed, said);
                let mut ui = simulate(&card, look, &i18n, &theme);
                assert!(ui.find(said.as_str()).is_ok(), "{tag} {card:?} {look:?}");
            }
        }
    }
}

#[test]
fn the_pro_note_says_seven_days_and_the_enterprise_one_thirty() {
    let (i18n, theme) = (I18n::builtin_for("en"), HyprnuxTheme::new(false));
    let pro = FlathubCard::new(CardVariant::Standard, Some(EditionNote::Pro7));
    let enterprise = FlathubCard::new(CardVariant::Standard, Some(EditionNote::Enterprise30));
    let note_pro = i18n.t(keys::WELCOME_FLATHUB_NOTE_PRO);
    let note_enterprise = i18n.t(keys::WELCOME_FLATHUB_NOTE_ENTERPRISE);
    assert!(
        note_pro.contains('7') && !note_pro.contains("30"),
        "{note_pro}"
    );
    assert!(
        note_enterprise.contains("30") && !note_enterprise.contains('7'),
        "{note_enterprise}"
    );

    let mut ui = simulate(&pro, Look::default(), &i18n, &theme);
    assert!(ui.find(note_pro.as_str()).is_ok());
    assert!(ui.find(note_enterprise.as_str()).is_err());
    let mut ui = simulate(&enterprise, Look::default(), &i18n, &theme);
    assert!(ui.find(note_enterprise.as_str()).is_ok());
    assert!(ui.find(note_pro.as_str()).is_err());
    // Community has no note at all.
    let mut ui = simulate(&standard(), Look::default(), &i18n, &theme);
    assert!(ui.find(note_pro.as_str()).is_err());
    assert!(ui.find(note_enterprise.as_str()).is_err());
}

#[test]
fn the_system_card_says_only_the_system_has_flathub() {
    let (i18n, theme) = (I18n::builtin_for("en"), HyprnuxTheme::new(false));
    let line = i18n.t(keys::WELCOME_FLATHUB_SYSTEM_ONLY);
    let system = FlathubCard::new(CardVariant::SystemOnly, None);
    let mut ui = simulate(&system, Look::default(), &i18n, &theme);
    assert!(ui.find(line.as_str()).is_ok());
    let mut ui = simulate(&standard(), Look::default(), &i18n, &theme);
    assert!(ui.find(line.as_str()).is_err());
    // It is still a card to answer: the same buttons, the same messages.
    let add = i18n.t(keys::WELCOME_FLATHUB_ADD);
    let sent = pressed(&system, Look::default(), &add);
    assert!(matches!(sent.as_slice(), [FlathubMsg::Add]));
}

#[test]
fn an_add_under_way_waits() {
    let i18n = I18n::builtin_for("en");
    let busy = FlathubCard {
        busy: true,
        ..standard()
    };
    for label in [
        i18n.t(keys::WELCOME_FLATHUB_NOT_NOW),
        i18n.t(keys::WELCOME_FLATHUB_ADD),
    ] {
        assert!(
            pressed(&busy, Look::default(), &label).is_empty(),
            "{label}"
        );
    }
    let theme = HyprnuxTheme::new(false);
    let mut ui = simulate(&busy, Look::default(), &i18n, &theme);
    assert!(ui
        .find(i18n.t(keys::WELCOME_FLATHUB_ADDING).as_str())
        .is_ok());
}

#[test]
fn a_failed_add_is_said_and_the_card_stays_to_answer() {
    let (i18n, theme) = (I18n::builtin_for("en"), HyprnuxTheme::new(false));
    let failed = FlathubCard {
        failed: true,
        ..standard()
    };
    let line = i18n.t(keys::WELCOME_FLATHUB_NOT_ADDED);
    let mut ui = simulate(&failed, Look::default(), &i18n, &theme);
    assert!(ui.find(line.as_str()).is_ok());
    let add = i18n.t(keys::WELCOME_FLATHUB_ADD);
    let sent = pressed(&failed, Look::default(), &add);
    assert!(matches!(sent.as_slice(), [FlathubMsg::Add]));
    let mut ui = simulate(&standard(), Look::default(), &i18n, &theme);
    assert!(ui.find(line.as_str()).is_err());
}

#[test]
fn the_body_says_what_flathub_brings_and_who_gets_it_is_left_to_advanced() {
    for (tag, said) in [
        ("en", "Find thousands more apps, right here in the Store."),
        (
            "fr",
            "Trouvez des milliers d’apps en plus, directement dans la Boutique.",
        ),
    ] {
        let i18n = I18n::builtin_for(tag);
        for card in every_card() {
            let texts = Texts::of(&card, Look::default(), &i18n);
            assert_eq!(texts.body, said, "{tag}");
            // Basic does not say for whom the apps are added.
            for text in texts.all() {
                let lower = text.to_lowercase();
                assert!(
                    !lower.contains("for you only") && !lower.contains("pour vous seulement"),
                    "{tag}: {text:?}"
                );
            }
        }
    }
}

#[test]
fn basic_never_says_remote_repository_or_package() {
    for tag in ["en", "fr"] {
        let i18n = I18n::builtin_for(tag);
        for card in every_card() {
            let texts = Texts::of(&card, Look::default(), &i18n);
            assert!(texts.detail.is_none());
            for text in texts.all() {
                assert!(forbidden_words(text).is_empty(), "{tag}: {text:?}");
                assert!(promise_words(text).is_empty(), "{tag}: {text:?}");
                let lower = text.to_lowercase();
                for word in [
                    "remote",
                    "dépôt",
                    "depot",
                    "paquet",
                    "package",
                    "repository",
                ] {
                    assert!(!lower.contains(word), "{tag}: {text:?}");
                }
                assert!(!text.is_empty());
            }
        }
    }
}

#[test]
fn the_card_makes_no_promise_at_any_level() {
    for tag in ["en", "fr"] {
        let i18n = I18n::builtin_for(tag);
        for card in every_card() {
            for look in every_look() {
                for text in Texts::of(&card, look, &i18n).all() {
                    assert!(promise_words(text).is_empty(), "{tag}: {text:?}");
                }
            }
        }
    }
}

#[test]
fn advanced_says_what_is_added_and_from_where_and_basic_does_not() {
    let i18n = I18n::builtin_for("en");
    let card = standard();
    let basic = Texts::of(&card, Look::default(), &i18n);
    assert!(basic.detail.is_none());
    let texts = Texts::of(&card, advanced(), &i18n);
    let detail = texts.detail.expect("Advanced says what is added");
    // The file the add reads: the shipped, checked one.
    assert!(detail.contains(FLATHUB_FILE), "{detail}");
    // Who gets it: this person only (the add is `--user`).
    assert!(detail.contains("for your user only"), "{detail}");
    // Basic's card carries none of it.
    for text in basic.all() {
        assert!(
            !text.contains(FLATHUB_FILE) && !text.contains("--"),
            "{text}"
        );
    }
}

/// The card draws no « Autres sources » link, at any level or state, in
/// either language: the Sources screen is reached from the
/// sidebar's foot, and the card stays as it was.
#[test]
fn the_card_draws_no_sources_link_at_any_level() {
    let theme = HyprnuxTheme::new(false);
    for tag in ["en", "fr"] {
        let i18n = I18n::builtin_for(tag);
        for card in every_card() {
            for look in every_look() {
                let mut ui = simulate(&card, look, &i18n, &theme);
                for link in ["Other sources", "Autres sources"] {
                    assert!(ui.find(link).is_err(), "{tag}: {link:?} on {look:?}");
                }
                // The words the card reads hold no such link either.
                for text in Texts::of(&card, look, &i18n).all() {
                    assert!(
                        !text.contains("Other sources") && !text.contains("Autres sources"),
                        "{tag}: {text:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn the_card_draws_in_dark_and_light() {
    // Both themes build the same card without a panic and say the same
    // words.
    let i18n = I18n::builtin_for("en");
    for dark in [false, true] {
        let theme = HyprnuxTheme::new(dark);
        let mut ui = simulate(&standard(), Look::default(), &i18n, &theme);
        assert!(ui.find(i18n.t(keys::WELCOME_FLATHUB_BODY).as_str()).is_ok());
    }
}

fn no_flatpak() -> FlathubCard {
    FlathubCard::new(CardVariant::NoFlatpak, None)
}

/// Without Flatpak the card says the Store does all of it, in
/// both languages, and its main button is « Activer Flatpak », which asks
/// to turn Flatpak on and nothing else; « Pas maintenant » stays the same
/// kept no. Fails on a card that asks to add Flathub with no Flatpak, or a
/// main button that sends anything but `Enable`.
#[test]
fn without_flatpak_the_card_says_the_store_does_it_all() {
    for (tag, said, button) in [
        (
            "en",
            "The Store installs Flatpak and adds Flathub for you.",
            "Turn on Flatpak",
        ),
        (
            "fr",
            "La Boutique installe Flatpak et ajoute Flathub pour vous.",
            "Activer Flatpak",
        ),
    ] {
        let i18n = I18n::builtin_for(tag);
        let texts = Texts::of(&no_flatpak(), Look::default(), &i18n);
        assert_eq!(texts.flatpak.as_deref(), Some(said), "{tag}");
        assert_eq!(texts.add, button, "{tag}");
        assert_eq!(
            texts.decline,
            i18n.t(keys::WELCOME_FLATHUB_NOT_NOW),
            "{tag}"
        );
        // The other cards do not say it.
        for variant in [
            CardVariant::Standard,
            CardVariant::SystemOnly,
            CardVariant::FlatpakInstalled,
        ] {
            let texts = Texts::of(&FlathubCard::new(variant, None), Look::default(), &i18n);
            assert_eq!(texts.flatpak, None, "{tag}: {variant:?}");
        }
    }
    let i18n = I18n::builtin_for("en");
    let enable = i18n.t(keys::WELCOME_FLATPAK_ENABLE);
    let sent = pressed(&no_flatpak(), Look::default(), &enable);
    assert!(matches!(sent.as_slice(), [FlathubMsg::Enable]), "{sent:?}");
    let texts = Texts::of(&no_flatpak(), advanced(), &i18n);
    for text in texts.all().into_iter().filter(|text| *text != enable) {
        let sent = pressed(&no_flatpak(), advanced(), text);
        assert!(
            !sent
                .iter()
                .any(|m| matches!(m, FlathubMsg::Enable | FlathubMsg::Add)),
            "{text:?}: {sent:?}"
        );
    }
    let sent = pressed(
        &no_flatpak(),
        Look::default(),
        &i18n.t(keys::WELCOME_FLATHUB_NOT_NOW),
    );
    assert!(matches!(sent.as_slice(), [FlathubMsg::NotNow]), "{sent:?}");
}

/// While Flatpak installs the card waits and says so; an install that
/// failed says so, in plain words, and offers it again. Fails on a button
/// that answers while it installs, or a failure said as Flathub's.
#[test]
fn without_flatpak_an_install_under_way_waits_and_a_failed_one_is_said() {
    let (i18n, theme) = (I18n::builtin_for("en"), HyprnuxTheme::new(false));
    let busy = FlathubCard {
        busy: true,
        ..no_flatpak()
    };
    for label in [
        i18n.t(keys::WELCOME_FLATHUB_NOT_NOW),
        i18n.t(keys::WELCOME_FLATPAK_ENABLE),
    ] {
        assert!(
            pressed(&busy, Look::default(), &label).is_empty(),
            "{label}"
        );
    }
    let mut ui = simulate(&busy, Look::default(), &i18n, &theme);
    assert!(ui.find("Installing Flatpak…").is_ok());

    let failed = FlathubCard {
        failed: true,
        ..no_flatpak()
    };
    let texts = Texts::of(&failed, Look::default(), &i18n);
    assert_eq!(
        texts.failed.as_deref(),
        Some("Flatpak could not be installed. You can try again.")
    );
    let sent = pressed(
        &failed,
        Look::default(),
        &i18n.t(keys::WELCOME_FLATPAK_ENABLE),
    );
    assert!(matches!(sent.as_slice(), [FlathubMsg::Enable]), "{sent:?}");
}

/// Flatpak installed from the card and Flathub not added: the card says
/// exactly that, and its main button adds Flathub, alone. Fails on a card
/// that offers Flatpak's install again, or says Flathub's usual failure.
#[test]
fn flatpak_installed_and_flathub_not_added_is_said_and_offered_alone() {
    for (tag, said) in [
        (
            "en",
            "Flatpak is installed, but Flathub couldn’t be added. Try again.",
        ),
        (
            "fr",
            "Flatpak est installé, mais Flathub n’a pas pu être ajouté. Réessayez.",
        ),
    ] {
        let i18n = I18n::builtin_for(tag);
        let failed = FlathubCard {
            failed: true,
            ..FlathubCard::new(CardVariant::FlatpakInstalled, None)
        };
        let texts = Texts::of(&failed, Look::default(), &i18n);
        assert_eq!(texts.failed.as_deref(), Some(said), "{tag}");
        assert_eq!(texts.add, i18n.t(keys::WELCOME_FLATHUB_ADD), "{tag}");
    }
    let i18n = I18n::builtin_for("en");
    let failed = FlathubCard {
        failed: true,
        ..FlathubCard::new(CardVariant::FlatpakInstalled, None)
    };
    let sent = pressed(&failed, Look::default(), &i18n.t(keys::WELCOME_FLATHUB_ADD));
    assert!(matches!(sent.as_slice(), [FlathubMsg::Add]), "{sent:?}");
}

/// Advanced says what the Store does without Flatpak: the package it
/// installs, that a password is asked, and the file Flathub is added from;
/// Basic does not. Fails on a detail that hides the install or the file.
#[test]
fn advanced_says_the_flatpak_package_and_the_file() {
    let i18n = I18n::builtin_for("en");
    for variant in [CardVariant::NoFlatpak, CardVariant::FlatpakInstalled] {
        let card = FlathubCard::new(variant, None);
        assert!(Texts::of(&card, Look::default(), &i18n).detail.is_none());
        let detail = Texts::of(&card, advanced(), &i18n)
            .detail
            .expect("Advanced says what is done");
        assert!(detail.contains("flatpak package"), "{detail}");
        assert!(detail.contains("password"), "{detail}");
        assert!(detail.contains(FLATHUB_FILE), "{detail}");
    }
}
