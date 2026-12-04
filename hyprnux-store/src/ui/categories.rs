//! The ten categories: their names, icons and colours, and the page of one
//! category.
//!
//! Each category has one colour ([`tint`]): the sidebar's icon tile, Discover's
//! poster, tile and row all derive from it; Discover draws them (`discover`).
//! A category page is its apps and tools as cards, 200 at a
//! time, then « Afficher plus »; its sort and filters are `refine`'s.

use hyprnux_ui::components::{self, CardLayout};
use hyprnux_ui::icons::{icon_text, IconName};
use hyprnux_ui::theme::HyprnuxTheme;
use hyprnux_ui::tint::{self, Tint};
use iced::widget::{column, container};
use iced::{Background, Border, Color, Element, Length};
use std::sync::OnceLock;

use super::cards::{self, Pill, Style};
use super::icons::mode_theme;
use super::level::Level;
use super::page::{self, Catalog, Ctx};
use super::refine::{self, Bar, Shown};
use crate::app::Message;
use crate::catalog::categories::Category;
use crate::catalog::snapshot::Snapshot;
use crate::i18n::{keys, Key};

/// The catalog key of a category's name.
pub fn label(category: Category) -> Key {
    match category {
        Category::Internet => keys::CATEGORY_INTERNET,
        Category::Communication => keys::CATEGORY_COMMUNICATION,
        Category::Office => keys::CATEGORY_OFFICE,
        Category::Graphics => keys::CATEGORY_GRAPHICS,
        Category::Audio => keys::CATEGORY_AUDIO,
        Category::Video => keys::CATEGORY_VIDEO,
        Category::Games => keys::CATEGORY_GAMES,
        Category::Learning => keys::CATEGORY_LEARNING,
        Category::Development => keys::CATEGORY_DEVELOPMENT,
        Category::Utilities => keys::CATEGORY_UTILITIES,
    }
}

pub fn icon(category: Category) -> IconName {
    match category {
        Category::Internet => IconName::Globe,
        Category::Communication => IconName::ChatCircle,
        Category::Office => IconName::FileText,
        Category::Graphics => IconName::PaintBrush,
        Category::Audio => IconName::MusicNotes,
        Category::Video => IconName::FilmStrip,
        Category::Games => IconName::GameController,
        Category::Learning => IconName::GraduationCap,
        Category::Development => IconName::Code,
        Category::Utilities => IconName::Wrench,
    }
}

/// The colour of a category's tile in the sidebar: the category's own, a
/// fixed hue (sRGB) that tells it from the others, never the theme's accent.
pub fn tint(category: Category) -> Color {
    let [r, g, b] = match category {
        Category::Internet => [0x2F, 0x80, 0xED],
        Category::Communication => [0x12, 0xB5, 0xCB],
        Category::Office => [0xF2, 0x99, 0x4A],
        Category::Graphics => [0xEB, 0x57, 0x57],
        Category::Audio => [0xE8, 0x55, 0x9A],
        Category::Video => [0xF2, 0x71, 0x1C],
        Category::Games => [0x27, 0xAE, 0x60],
        Category::Learning => [0xF2, 0xC9, 0x4C],
        Category::Development => [0x9B, 0x51, 0xE0],
        Category::Utilities => [0x82, 0x82, 0x82],
    };
    Color::from_rgb8(r, g, b)
}

/// The gradient and ink of a category's poster (an `app_card_poster`'s
/// backdrop): the category's own colour ([`tint`]) taken the way an app's
/// icon colour is, softened into the window's tint, its ink holding the
/// contrast on the whole gradient. Found once per mode: a tint depends on
/// the theme's mode alone, and no `view` measures a contrast.
pub fn poster_tint(category: Category, theme: &HyprnuxTheme) -> Tint {
    static DARK: OnceLock<[Tint; 10]> = OnceLock::new();
    static LIGHT: OnceLock<[Tint; 10]> = OnceLock::new();
    let (table, dark) = if theme.is_dark() {
        (&DARK, true)
    } else {
        (&LIGHT, false)
    };
    table.get_or_init(|| {
        let mode = mode_theme(dark);
        Category::ALL.map(|category| {
            let [r, g, b, _] = tint(category).into_rgba8();
            tint::tint_from_rgba(&[r, g, b, 255], 1, 1, &mode)
        })
    })[category.index()]
}

// hyprnux-ui keeps `tinted_tile` private: this copy goes away once it is public.
/// The category's icon on a rounded square of its tile colours
/// ([`tint::tile_colors`]: the sidebar's own), `side` px wide and tall,
/// the glyph `glyph` px. The glyph is drawn with `icon_text`, never raw.
pub fn tinted_tile<'a>(
    theme: &HyprnuxTheme,
    category: Category,
    glyph: f32,
    side: Length,
) -> Element<'a, Message> {
    let (fill, ink) = tint::tile_colors(tint(category), theme);
    let radius = theme.radii().small;
    container(
        icon_text(icon(category), glyph)
            .line_height(1.0)
            .style(theme.text_style(ink)),
    )
    .center_x(side)
    .center_y(side)
    .style(move |_theme: &iced::Theme| container::Style {
        background: Some(Background::Color(fill)),
        border: Border {
            radius: radius.into(),
            ..Border::default()
        },
        ..container::Style::default()
    })
    .into()
}

/// How many apps a category holds, as the snapshot lists them.
pub fn count(snapshot: &Snapshot, category: Category) -> usize {
    snapshot.by_category[category.index()].len()
}

/// The catalog as a screen of this module draws it, or what to draw
/// instead: `Err` holds the skeleton or the unavailable state.
fn ready<'a>(
    ctx: &Ctx<'a>,
    catalog: Catalog<'a>,
    loading: impl FnOnce() -> Element<'a, Message>,
) -> Result<&'a Snapshot, Element<'a, Message>> {
    match (catalog.ready(), catalog) {
        (Some(snapshot), _) => Ok(snapshot),
        (None, Catalog::Loading) => Err(loading()),
        (None, _) => Err(page::unavailable(ctx)),
    }
}

/// How a category page draws its cards (the `cards` variant).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Cards {
    /// Feature cards: the icon on a tinted plate, two lines of summary and
    /// the license (and in Advanced the source).
    #[default]
    Feature,
    /// The compact tiles, with the same meta line as badges.
    Tile,
    /// Full-width rows.
    Row,
}

impl Cards {
    /// The variant's values, first is the default.
    #[cfg(debug_assertions)]
    pub const VARIANTS: &'static [&'static str] = &["feature", "tile", "row"];

    pub fn from_variant(value: Option<&str>) -> Self {
        match value {
            Some("tile") => Self::Tile,
            Some("row") => Self::Row,
            _ => Self::Feature,
        }
    }
}

/// What a category page needs besides the catalog: how it is dressed and
/// what its sort and filters give.
#[derive(Clone, Copy)]
pub struct PageLook<'a> {
    pub pill: Pill,
    pub cards: Cards,
    pub level: Level,
    /// The list the sort and filters give, and the strings of their tools.
    pub shown: &'a Shown,
    pub bar: &'a Bar,
}

/// One category: its apps and tools as cards, in the order and under the
/// filters of `look`.
pub fn page<'a>(
    ctx: &Ctx<'a>,
    catalog: Catalog<'a>,
    category: Category,
    look: PageLook<'a>,
) -> Element<'a, Message> {
    let theme = ctx.theme;
    let snapshot = match ready(ctx, catalog, || {
        page::preparing(ctx, page::skeleton(ctx, CardLayout::Tile, 8))
    }) {
        Ok(snapshot) => snapshot,
        Err(instead) => return instead,
    };
    let mut screen = column![].spacing(theme.spacing().md);
    if !snapshot.has_app_details() {
        screen = screen.push(page::details_missing(ctx));
    }
    if snapshot.by_category[category.index()].is_empty() {
        return screen
            .push(components::empty_state(
                icon(category),
                &ctx.i18n.t(keys::CATEGORY_EMPTY),
                "",
                None::<Element<'_, Message>>,
                theme,
            ))
            .into();
    }
    let list = &look.shown.listing.items;
    if list.is_empty() {
        // Apps there are, and the filters keep none: say so, and offer to
        // take each filter off.
        return screen.push(refine::no_match(ctx, look.bar)).into();
    }
    let shown = list.len().min(ctx.limit);
    let style = Style {
        layout: match look.cards {
            Cards::Row => CardLayout::Row,
            Cards::Feature | Cards::Tile => CardLayout::Tile,
        },
        pill: look.pill,
        size: false,
        anchored: true,
    };
    let cards = list[..shown]
        .iter()
        .map(|at| {
            let item = &snapshot.items[*at];
            let meta = refine::meta(item, look.level, ctx.i18n);
            match look.cards {
                Cards::Feature => cards::feature_card(ctx, item, style, &meta),
                Cards::Tile | Cards::Row => cards::card_with(ctx, item, style, &meta),
            }
        })
        .collect();
    screen = screen.push(match look.cards {
        Cards::Feature => page::feature_grid(ctx, cards),
        Cards::Tile | Cards::Row => page::cards_layout(ctx, cards, style.layout),
    });
    if let Some(more) = page::show_more(ctx, shown, list.len()) {
        screen = screen.push(more);
    }
    screen.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_category_has_a_name_in_both_languages() {
        for tag in ["fr", "en"] {
            let i18n = crate::i18n::I18n::builtin_for(tag);
            let names: Vec<String> = Category::ALL
                .iter()
                .map(|category| i18n.t(label(*category)))
                .collect();
            assert!(
                names.iter().all(|name| !name.starts_with("store.")),
                "{tag}"
            );
            let mut sorted = names.clone();
            sorted.sort();
            sorted.dedup();
            assert_eq!(sorted.len(), names.len(), "{tag}: distinct names");
        }
    }

    /// A poster's tint comes from the category's one colour, the same the
    /// sidebar's tile has, and its ink reads on the whole gradient.
    #[test]
    fn a_poster_tint_derives_from_the_category_colour_and_holds_its_ink() {
        use hyprnux_ui::contrast::contrast_ratio;
        for dark in [true, false] {
            let theme = mode_theme(dark);
            let mut starts = Vec::new();
            for category in Category::ALL {
                let poster = poster_tint(category, &theme);
                let [r, g, b, _] = tint(category).into_rgba8();
                assert_eq!(
                    poster,
                    tint::tint_from_rgba(&[r, g, b, 255], 1, 1, &theme),
                    "{category:?} dark={dark}"
                );
                for under in [poster.start, poster.end] {
                    assert!(
                        contrast_ratio(poster.ink, under) >= tint::INK_CONTRAST,
                        "{category:?} dark={dark}"
                    );
                }
                starts.push(format!("{:?}", poster.start));
            }
            starts.sort();
            starts.dedup();
            assert_eq!(starts.len(), 10, "ten colours, dark={dark}");
        }
        // The two modes do not share a table.
        assert_ne!(
            poster_tint(Category::Internet, &mode_theme(true)),
            poster_tint(Category::Internet, &mode_theme(false))
        );
    }

    #[test]
    fn every_category_has_its_own_icon() {
        let mut icons: Vec<String> = Category::ALL
            .iter()
            .map(|category| format!("{:?}", icon(*category)))
            .collect();
        icons.sort();
        icons.dedup();
        assert_eq!(icons.len(), Category::ALL.len());
    }

    #[test]
    fn a_count_is_the_apps_and_tools_listed_in_the_category() {
        let snapshot =
            crate::ui::test_category_snapshot(&[("Network", 3), ("Game", 2), ("Audio", 1)], 0);
        assert_eq!(count(&snapshot, Category::Internet), 3);
        assert_eq!(count(&snapshot, Category::Games), 2);
        assert_eq!(count(&snapshot, Category::Audio), 1);
        for empty in [Category::Office, Category::Video, Category::Utilities] {
            assert_eq!(count(&snapshot, empty), 0);
        }
    }

    #[test]
    fn a_system_component_is_in_no_category_count() {
        let snapshot = crate::ui::test_snapshot("en");
        let total: usize = Category::ALL
            .into_iter()
            .map(|category| count(&snapshot, category))
            .sum();
        let listed: usize = snapshot
            .items
            .iter()
            .filter(|item| !item.kind.is_system())
            .map(|item| item.categories.len())
            .sum();
        assert_eq!(total, listed, "an app in two categories counts in both");
        assert!(snapshot.items.iter().any(|item| item.kind.is_system()));
    }

    #[test]
    fn the_count_is_said_with_the_plural_of_each_language() {
        let say = |tag: &str, count: u64| {
            crate::i18n::I18n::builtin_for(tag).t_count(keys::CATEGORY_COUNT, count)
        };
        assert_eq!(say("en", 1), "1 app");
        assert_eq!(say("en", 12), "12 apps");
        assert_eq!(say("fr", 0), "0 app");
        assert_eq!(say("fr", 1), "1 app");
        assert_eq!(say("fr", 12), "12 apps");
        assert_eq!(say("fr", 1214), "1\u{202f}214 apps");
    }
}
