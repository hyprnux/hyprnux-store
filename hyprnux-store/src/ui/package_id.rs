//! The package an app is listed by, in small type under its name.
//!
//! A name does not tell two apps apart: « Agenda » is gnome-agenda in one
//! place and maui-agenda in another. So every card and every page says which
//! package it shows, as its source calls it: a pacman or AUR package name, a
//! Flatpak's application id, an AppImage's file. It is the raw identifier,
//! never a sentence, so it is not translated.
//!
//! The identifier is the one of the Offering the item shows: the best of
//! the offerings of the source the page picked, or of all of them on a card
//! ([`prefer::main_offering`]: an installed source first, the AUR never
//! ahead of another source; with `net`, `flatpak_link::main_offering` on
//! top of it for all of them: an offer of a Flatpak remote the person added
//! by hand never comes before Flathub's). For an app of the AUR's, or the
//! community version of an app, it is the variant « Installer » takes, as
//! the variant picker says.
//!
//! A card carries it as its caption (hyprnux-ui's `AppCardContent`), a page
//! as the line under its name ([`line`]), and a poster, which has no
//! caption, says it before the category ([`poster_summary`]).

use hyprnux_ui::primitives::{text_ellipsis, Cut};
use iced::{Color, Element, Length};

use super::browse::variant_picker;
use super::page::Ctx;
use super::variant_picker::VariantPicker;
use crate::app::Message;
use crate::catalog::community::AurEntry;
#[cfg(feature = "net")]
use crate::catalog::flatpak_link;
use crate::catalog::merge::Entry;
use crate::catalog::snapshot::Item;
use crate::catalog::{prefer, Offering, PackageKey, SourceOrder};
use crate::ident::SourceId;

/// The most characters of an identifier a poster's line keeps before it is
/// cut in the middle.
const POSTER_MAX: usize = 26;

/// What `key` is called in its source.
pub fn key_text(key: &PackageKey) -> &str {
    match key {
        PackageKey::Pacman { name, .. } | PackageKey::Aur { name } => name.as_str(),
        PackageKey::Flatpak { flatpak_ref, .. } => flatpak_ref.id(),
        PackageKey::AppImage { file } => file.as_str(),
        PackageKey::Snap { name } => name.as_str(),
    }
}

/// The Offering `item` shows. Of source `picked` when it has one (a page's
/// « Une autre source »; for the AUR the variant `picker` has chosen of
/// `aur`, the AUR packages joined to the item), else the main one under
/// `order`. An app of the AUR's shows its variant the same way.
pub fn offering<'a>(
    item: &'a Item,
    aur: Option<&'a AurEntry>,
    picked: Option<SourceId>,
    order: &SourceOrder,
    picker: Option<&VariantPicker>,
) -> Option<&'a Offering> {
    let variant = |entry: &'a AurEntry| {
        let chosen = picker.and_then(VariantPicker::chosen);
        chosen
            .and_then(|kind| entry.variant(kind))
            .unwrap_or_else(|| entry.lead())
            .offering
    };
    if let Entry::Aur(entry) = &item.entry {
        return Some(variant(entry));
    }
    let offerings = item.entry.offerings();
    let main = |source: Option<SourceId>| {
        // All the offerings of a card or a page: a remote the person added
        // by hand does not come before Flathub's (the Install button's
        // target already follows the same rule).
        #[cfg(feature = "net")]
        if source.is_none() {
            return flatpak_link::main_offering(offerings, None, order, None);
        }
        prefer::main_offering(
            offerings
                .iter()
                .filter(move |offering| source.is_none_or(|source| offering.source() == source)),
            None,
            order,
            None,
        )
    };
    match picked {
        Some(source) => main(Some(source)).or_else(|| {
            (source == SourceId::Aur)
                .then(|| aur.map(variant))
                .flatten()
                .or_else(|| main(None))
        }),
        None => main(None),
    }
}

/// The caption of `item`'s card: the identifier of the package it shows,
/// or an empty line for an app with none, so a grid keeps its heights.
pub fn caption(ctx: &Ctx<'_>, item: &Item) -> String {
    identifier(ctx, item).unwrap_or_default().to_string()
}

/// The identifier of the package `item`'s card shows.
pub fn identifier<'a>(ctx: &Ctx<'_>, item: &'a Item) -> Option<&'a str> {
    let aur = match &item.entry {
        Entry::Aur(entry) => Some(entry),
        _ => None,
    };
    let picker = variant_picker(ctx, item, aur);
    offering(item, None, None, ctx.source_order, picker.as_ref())
        .map(|offering| key_text(&offering.key))
}

/// The identifier of the package `item`'s page shows for the source
/// `picked`, `aur` being the AUR packages joined to it.
pub fn of_page<'a>(
    ctx: &Ctx<'_>,
    item: &'a Item,
    aur: Option<&'a AurEntry>,
    picked: Option<SourceId>,
) -> Option<&'a str> {
    let picker = variant_picker(ctx, item, aur);
    offering(item, aur, picked, ctx.source_order, picker.as_ref())
        .map(|offering| key_text(&offering.key))
}

/// `id` as a small line in `ink`, as wide as the room it is given and cut
/// with « … » in the middle where it does not fit (the whole of it in a
/// tooltip then).
pub fn line<'a>(ctx: &Ctx<'a>, id: &str, ink: Color) -> Element<'a, Message> {
    let theme = ctx.theme;
    text_ellipsis(id, theme)
        .size(theme.typography().caption)
        .font(theme.fonts().small)
        .color(ink)
        .cut(Cut::Middle)
        .width(Length::Fill)
        .tooltip_when_cut()
        .into()
}

/// A poster's summary line: the identifier, then the category. A poster has
/// no caption and its line is a plain string, so the identifier is cut in
/// the middle by characters ([`middle`]).
pub fn poster_summary(id: Option<&str>, category: Option<String>) -> Option<String> {
    match (id, category) {
        (Some(id), Some(category)) => Some(format!("{} · {category}", middle(id, POSTER_MAX))),
        (Some(id), None) => Some(middle(id, POSTER_MAX)),
        (None, category) => category,
    }
}

/// `text` kept whole when it has `max` characters or fewer, else its start
/// and its end with « … » between them, `max` characters in all (the start
/// takes the odd one).
pub fn middle(text: &str, max: usize) -> String {
    let length = text.chars().count();
    if length <= max {
        return text.to_string();
    }
    if max == 0 {
        return String::new();
    }
    let kept = max - 1;
    let head = kept.div_ceil(2);
    let tail = kept - head;
    let start: String = text.chars().take(head).collect();
    let end: String = text.chars().skip(length - tail).collect();
    format!("{start}…{end}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_short_identifier_is_kept_whole() {
        assert_eq!(middle("gnome-agenda", 26), "gnome-agenda");
        assert_eq!(middle("abcde", 5), "abcde");
        assert_eq!(middle("", 5), "");
    }

    #[test]
    fn a_long_identifier_keeps_its_start_and_its_end() {
        assert_eq!(middle("org.mozilla.firefox.nightly", 12), "org.mo…ghtly");
        assert_eq!(middle("abcdefgh", 6), "abc…gh");
        assert_eq!(middle("abcdefgh", 7), "abc…fgh");
    }

    #[test]
    fn the_cut_line_is_exactly_the_room_it_was_given() {
        for max in 1..=9 {
            let cut = middle("abcdefghijklmnop", max);
            assert_eq!(cut.chars().count(), max, "{cut}");
        }
        assert_eq!(middle("abcdefghij", 1), "…");
        assert_eq!(middle("abcdefghij", 0), "");
    }

    #[test]
    fn it_counts_characters_not_bytes() {
        assert_eq!(middle("éééééééé", 5), "éé…éé");
        assert_eq!(middle("日本語のアプリです", 5), "日本…です");
    }

    #[test]
    fn a_poster_says_the_package_then_the_category() {
        let category = || Some("Bureautique".to_string());
        assert_eq!(
            poster_summary(Some("gnome-agenda"), category()).as_deref(),
            Some("gnome-agenda · Bureautique")
        );
        assert_eq!(
            poster_summary(Some("gnome-agenda"), None).as_deref(),
            Some("gnome-agenda")
        );
        assert_eq!(
            poster_summary(None, category()).as_deref(),
            Some("Bureautique")
        );
        assert_eq!(poster_summary(None, None), None);
        let long = "a-very-long-package-name-indeed-yes";
        let said = poster_summary(Some(long), category()).unwrap();
        assert!(said.starts_with("a-very-long-p…e-indeed-yes · "), "{said}");
    }

    #[cfg(feature = "net")]
    mod flatpak_remotes {
        use super::*;
        use crate::backend::types::InstallReason;
        use crate::catalog::merge::PackageEntry;
        use crate::catalog::{Listing, Status};
        use crate::ident::FlatpakInstallation;

        fn key(remote: &str) -> PackageKey {
            PackageKey::Flatpak {
                installation: FlatpakInstallation::User,
                remote: remote.parse().unwrap(),
                flatpak_ref: "app/org.example.App/x86_64/stable".parse().unwrap(),
            }
        }

        fn flatpak(remote: &str, installed: bool) -> Offering {
            let status = if installed {
                Status::Installed {
                    version: "1".to_string(),
                    reason: InstallReason::Explicit,
                    offered: None,
                    update: false,
                }
            } else {
                Status::Available {
                    version: "1".to_string(),
                }
            };
            Offering::new(key(remote), status, Listing::default())
        }

        /// An item of the fixtures turned into one held by `offerings`.
        fn item_of(offerings: Vec<Offering>) -> Item {
            let mut item = crate::ui::test_snapshot("en")
                .items
                .iter()
                .find(|item| !item.kind.is_system())
                .expect("an app in the fixtures")
                .clone();
            item.entry = Entry::Package(PackageEntry {
                offerings,
                kind: item.kind,
                reason: item.reason,
                install_date: None,
                license: None,
                updated_at: None,
            });
            item
        }

        fn shown(offerings: Vec<Offering>) -> PackageKey {
            let item = item_of(offerings);
            let order = SourceOrder::default();
            offering(&item, None, None, &order, None)
                .expect("an offering")
                .key
                .clone()
        }

        #[test]
        fn a_card_with_two_flatpak_offers_shows_flathubs_not_a_remote_added_by_hand() {
            // `aaa-extra` comes before `flathub` by key, which the plain
            // ranking falls back on between two offers of one source.
            assert_eq!(
                shown(vec![flatpak("aaa-extra", false), flatpak("flathub", false)]),
                key("flathub")
            );
            assert_eq!(
                shown(vec![flatpak("flathub", false), flatpak("aaa-extra", false)]),
                key("flathub")
            );
        }

        #[test]
        fn a_remote_added_by_hand_is_shown_when_installed_or_alone() {
            assert_eq!(
                shown(vec![flatpak("aaa-extra", true), flatpak("flathub", false)]),
                key("aaa-extra")
            );
            assert_eq!(shown(vec![flatpak("aaa-extra", false)]), key("aaa-extra"));
        }
    }
}
