//! The banner of the Flathub offer, read as a person reads it: what it says
//! in both languages, and what its one button sends. The button sends the
//! card's own main message for the same state and nothing else; nothing is
//! sent before a press.

use iced_test::Simulator;

use super::*;
use crate::i18n::wording::{forbidden_words, promise_words};
use crate::ui::welcome::{FlathubCard, Look, Offer, Texts as CardTexts};

const SIZE: iced::Size = iced::Size::new(900.0, 200.0);

const VARIANTS: [CardVariant; 4] = [
    CardVariant::Standard,
    CardVariant::SystemOnly,
    CardVariant::NoFlatpak,
    CardVariant::FlatpakInstalled,
];

fn banner(variant: CardVariant) -> Banner {
    Banner {
        variant,
        busy: false,
        failed: false,
    }
}

/// Every banner the app can draw.
fn every_banner() -> Vec<Banner> {
    let mut all = Vec::new();
    for variant in VARIANTS {
        for (busy, failed) in [(false, false), (true, false), (false, true)] {
            all.push(Banner {
                variant,
                busy,
                failed,
            });
        }
    }
    all
}

fn simulate<'a>(banner: &Banner, i18n: &I18n, theme: &HyprnuxTheme) -> Simulator<'a, FlathubMsg> {
    Simulator::with_size(iced::Settings::default(), SIZE, view(banner, i18n, theme))
}

/// The messages a press on `text` sends on `banner`.
fn pressed(banner: &Banner, text: &str) -> Vec<FlathubMsg> {
    let (i18n, theme) = (I18n::builtin_for("en"), HyprnuxTheme::new(false));
    let mut ui = simulate(banner, &i18n, &theme);
    let _ = ui.click(text);
    ui.into_messages().collect()
}

/// The messages a press on the main button of the card for `variant` sends.
fn card_main(variant: CardVariant) -> Vec<FlathubMsg> {
    let (i18n, theme) = (I18n::builtin_for("en"), HyprnuxTheme::new(false));
    let card = FlathubCard::new(variant, None);
    let main = CardTexts::of(&card, Look::default(), &i18n).add;
    let mut ui = Simulator::with_size(
        iced::Settings::default(),
        iced::Size::new(900.0, 700.0),
        crate::ui::welcome::view_with(&card, Look::default(), &i18n, &theme),
    );
    let _ = ui.click(main.as_str());
    ui.into_messages().collect()
}

fn shown(messages: &[FlathubMsg]) -> Vec<String> {
    messages.iter().map(|m| format!("{m:?}")).collect()
}

/// The button of the banner sends exactly what the card's main button sends
/// for the same state: `Enable` without Flatpak, `Add` otherwise, one
/// message each, never `NotNow` or `Dismiss`. Fails on a banner that adds
/// a message of its own, or that asks Flatpak's install where the card asks
/// Flathub's add (or the other way round).
#[test]
fn the_button_sends_the_cards_main_message_in_every_state() {
    let i18n = I18n::builtin_for("en");
    let button = i18n.t(keys::WELCOME_BANNER_ENABLE);
    for variant in VARIANTS {
        let from_banner = pressed(&banner(variant), &button);
        let from_card = card_main(variant);
        assert_eq!(from_banner.len(), 1, "{variant:?}: {from_banner:?}");
        assert_eq!(shown(&from_banner), shown(&from_card), "{variant:?}");
        let expected = if variant == CardVariant::NoFlatpak {
            matches!(from_banner.as_slice(), [FlathubMsg::Enable])
        } else {
            matches!(from_banner.as_slice(), [FlathubMsg::Add])
        };
        assert!(expected, "{variant:?}: {from_banner:?}");
    }
}

/// No other text of the banner sends anything; drawing it sends nothing.
#[test]
fn nothing_is_sent_before_a_press_and_only_the_button_answers() {
    let (i18n, theme) = (I18n::builtin_for("en"), HyprnuxTheme::new(false));
    for banner in every_banner() {
        let ui = simulate(&banner, &i18n, &theme);
        assert_eq!(ui.into_messages().count(), 0, "{banner:?}");
        let texts = Texts::of(&banner, &i18n);
        for text in texts
            .all()
            .into_iter()
            .filter(|text| Some(*text) != texts.button.as_deref())
        {
            // Pressing the line itself does nothing.
            assert!(pressed(&banner, text).is_empty(), "{banner:?}: {text:?}");
        }
    }
}

/// The words, in both languages: the invitation, the button, and what each
/// state says instead (the card's own lines, never new ones).
#[test]
fn the_banner_says_what_the_offer_says_in_both_languages() {
    for (tag, line, button) in [
        (
            "en",
            "More apps with Flathub: the Store can install everything for you.",
            "Turn on",
        ),
        (
            "fr",
            "Plus d’apps avec Flathub\u{a0}: la Boutique peut tout installer pour vous.",
            "Activer",
        ),
    ] {
        let i18n = I18n::builtin_for(tag);
        for variant in VARIANTS {
            let texts = Texts::of(&banner(variant), &i18n);
            assert_eq!(texts.line, line, "{tag} {variant:?}");
            assert_eq!(texts.button.as_deref(), Some(button), "{tag} {variant:?}");
            // Busy: the card's line for the work, and no button.
            let busy = Texts::of(
                &Banner {
                    busy: true,
                    ..banner(variant)
                },
                &i18n,
            );
            assert_eq!(busy.line, i18n.t(variant.busy_key()), "{tag} {variant:?}");
            assert_eq!(busy.button, None, "{tag} {variant:?}");
            // Failed: the card's line for the failure, the button asks again.
            let failed = Texts::of(
                &Banner {
                    failed: true,
                    ..banner(variant)
                },
                &i18n,
            );
            assert_eq!(
                failed.line,
                i18n.t(variant.failed_key()),
                "{tag} {variant:?}"
            );
            assert_eq!(failed.button.as_deref(), Some(button), "{tag} {variant:?}");
        }
    }
}

/// A banner whose work runs has no button to press, and says the work is
/// under way.
#[test]
fn while_the_work_runs_the_banner_has_no_button() {
    let (i18n, theme) = (I18n::builtin_for("en"), HyprnuxTheme::new(false));
    for variant in VARIANTS {
        let busy = Banner {
            busy: true,
            ..banner(variant)
        };
        let mut ui = simulate(&busy, &i18n, &theme);
        assert!(ui.find(i18n.t(variant.busy_key()).as_str()).is_ok());
        assert!(ui
            .find(i18n.t(keys::WELCOME_BANNER_ENABLE).as_str())
            .is_err());
        assert!(pressed(&busy, &i18n.t(keys::WELCOME_BANNER_ENABLE)).is_empty());
    }
}

/// Basic words only: never a word Basic does not use, never a promise, in
/// either language, in every state.
#[test]
fn the_banner_uses_plain_words_and_makes_no_promise() {
    for tag in ["en", "fr"] {
        let i18n = I18n::builtin_for(tag);
        for banner in every_banner() {
            for text in Texts::of(&banner, &i18n).all() {
                assert!(!text.is_empty());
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
                    "terminal",
                ] {
                    assert!(!lower.contains(word), "{tag}: {text:?}");
                }
            }
        }
    }
}

/// Both themes draw the banner, in every state, and say the same words.
#[test]
fn the_banner_draws_in_dark_and_light() {
    let i18n = I18n::builtin_for("en");
    for dark in [false, true] {
        let theme = HyprnuxTheme::new(dark);
        for banner in every_banner() {
            let mut ui = simulate(&banner, &i18n, &theme);
            let line = Texts::of(&banner, &i18n).line;
            assert!(ui.find(line.as_str()).is_ok(), "{banner:?} dark={dark}");
        }
    }
}

/// The `flathub-offer` variant: `banner` is the default, `card-only` the
/// other, and anything else is the default.
#[test]
fn the_offer_variant_defaults_to_the_banner() {
    assert_eq!(Offer::default(), Offer::Banner);
    assert_eq!(Offer::from_variant(None), Offer::Banner);
    assert_eq!(Offer::from_variant(Some("banner")), Offer::Banner);
    assert_eq!(Offer::from_variant(Some("card-only")), Offer::CardOnly);
    assert_eq!(Offer::from_variant(Some("nope")), Offer::Banner);
    #[cfg(debug_assertions)]
    assert_eq!(Offer::VARIANTS, &["banner", "card-only"]);
}
