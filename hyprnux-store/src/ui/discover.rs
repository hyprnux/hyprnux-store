//! Découvrir: the shop window. On top, what the editorial file features,
//! then its shelves (« Choix de Hyprnux », « Populaires », « Nouveau chez
//! Hyprnux » and its themed collections), then the ten categories. Every
//! app in it is one the person does not have yet, and every list comes from
//! the editorial file ([`showcase`]): nothing is written in the code, and
//! nothing is made up. Without editorial data Discover is the ten
//! categories alone, as large posters; it is never empty. Over them, one
//! sentence says why the showcase is empty ([`ShowcaseGap`]): with a list
//! of the system missing, « Nos suggestions s’afficheront après une mise à
//! jour du système. » and « Mettre à jour », which opens the Updates screen
//! (nothing starts from here); for any other cause, that the suggestions
//! are not available. « Installées récemment » is the Installed page's.
//!
//! The `discover` variant picks the look: `hero` (featured stories on a
//! sideways shelf, then shelves of posters and tiles), `magazine` (one
//! large story, then a grid of stories and collections, the picks as
//! feature cards and the popular apps ranked) or `mosaic` (one wall of
//! stories, collections and posters in columns).

mod looks;
pub mod parts;
pub mod showcase;

use hyprnux_ui::components::{
    self, AppCardContent, AppCardOptions, GridTile, ReflowGridOptions, RowLeading, TileGridOptions,
};
use hyprnux_ui::icons::icon_text;
use hyprnux_ui::primitives::{self, caption_secondary, skeleton_block, ButtonVariant};
use hyprnux_ui::tokens::app_card::POSTER_HEIGHT;
use iced::widget::{column, container, text, Space};
use iced::{Element, Length};

use super::cards::Pill;
use super::categories;
use super::history::Route;
use super::page::{self, Catalog, Ctx};
use crate::app::Message;
use crate::catalog::categories::Category;
use crate::catalog::editorial::ShowcaseGap;
use crate::catalog::snapshot::Snapshot;
use crate::i18n::keys;

/// Discover's look (the `discover` variant).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Layout {
    /// The featured apps as large stories on a sideways shelf, then a shelf
    /// per list: posters for the picks, tiles for the rest, feature cards
    /// for a collection; the categories as tiles.
    #[default]
    Hero,
    /// One large story, then two columns of stories and collections, the
    /// picks as feature cards, the popular apps ranked in rows; the
    /// categories as a list.
    Magazine,
    /// One wall in columns: stories, collections and posters mixed, then
    /// the categories as posters.
    Mosaic,
}

impl Layout {
    /// The variant's values, first is the default.
    #[cfg(debug_assertions)]
    pub const VARIANTS: &'static [&'static str] = &["hero", "magazine", "mosaic"];

    pub fn from_variant(value: Option<&str>) -> Self {
        match value {
            Some("magazine") => Self::Magazine,
            Some("mosaic") => Self::Mosaic,
            _ => Self::Hero,
        }
    }
}

/// How the ten categories are drawn under the showcase, or alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Categories {
    Posters,
    Tiles,
    List,
}

/// The narrowest a poster gets before a column is dropped, and the most
/// columns: one to four to a row as the window widens.
const POSTER_MIN_WIDTH: f32 = 280.0;
const POSTER_COLUMNS: usize = 4;

/// The poster's icon, in px: the card's middle, over the band of its name.
const POSTER_GLYPH: f32 = 64.0;

/// The tiles: four or five to a row, at least this wide.
const TILE_OPTIONS: TileGridOptions = TileGridOptions {
    min_tile_width: 150.0,
    max_columns: 5,
};

/// The tile's colour square: its icon and the count under it.
const TILE_GLYPH: f32 = 32.0;
const TILE_WELL_HEIGHT: f32 = 92.0;

/// The list row's icon, in px.
const ROW_GLYPH: f32 = 20.0;

/// Where a category's card, tile or row leads.
fn opens(category: Category) -> Message {
    Message::Navigate(Route::Category(category), None)
}

/// How many apps a category holds as its card says it, or nothing for a
/// category with none: « 0 app » says nothing a card without a number
/// does not.
fn count_text(ctx: &Ctx<'_>, snapshot: &Snapshot, category: Category) -> Option<String> {
    let count = categories::count(snapshot, category);
    (count > 0).then(|| ctx.i18n.t_count(keys::CATEGORY_COUNT, count as u64))
}

/// A category as a poster: its icon in the middle of a card in its colour,
/// its name and its count in the band at the foot.
fn poster<'a>(ctx: &Ctx<'a>, snapshot: &Snapshot, category: Category) -> Element<'a, Message> {
    let theme = ctx.theme;
    let tint = categories::poster_tint(category, theme);
    let icon = icon_text(categories::icon(category), POSTER_GLYPH)
        .line_height(1.0)
        .style(theme.text_style(tint.ink));
    components::app_card_poster(
        AppCardContent {
            icon: icon.into(),
            title: ctx.i18n.t(categories::label(category)),
            caption: None,
            summary: count_text(ctx, snapshot, category),
            badges: Vec::new(),
            trailing: None,
        },
        AppCardOptions {
            backdrop: Some(tint),
            ..AppCardOptions::default()
        },
        opens(category),
        theme,
    )
}

fn posters<'a>(ctx: &Ctx<'a>, snapshot: &Snapshot) -> Element<'a, Message> {
    components::reflow_grid_with_focus(
        Category::ALL
            .into_iter()
            .map(|category| poster(ctx, snapshot, category))
            .collect(),
        ReflowGridOptions {
            min_item_width: POSTER_MIN_WIDTH,
            max_columns: POSTER_COLUMNS,
            spacing: None,
        },
        Message::FocusMoved,
        ctx.theme,
    )
}

/// The tile's well: the icon on a square of the category's colour, wide as
/// the tile, with the count under the icon in the colour's ink. The grid
/// sets the name under it.
fn tile_well<'a>(ctx: &Ctx<'a>, category: Category, count: Option<&str>) -> Element<'a, Message> {
    let theme = ctx.theme;
    let (fill, ink) = hyprnux_ui::tint::tile_colors(categories::tint(category), theme);
    let mut content = column![icon_text(categories::icon(category), TILE_GLYPH)
        .line_height(1.0)
        .style(theme.text_style(ink))]
    .spacing(theme.spacing().xxs)
    .align_x(iced::Alignment::Center);
    if let Some(count) = count {
        content = content.push(
            text(count.to_string())
                .font(theme.fonts().small)
                .size(theme.typography().caption)
                .style(theme.text_style(ink)),
        );
    }
    let radius = theme.radii().small;
    container(content)
        .center_x(Length::Fill)
        .center_y(Length::Fixed(TILE_WELL_HEIGHT))
        .style(move |_theme: &iced::Theme| container::Style {
            background: Some(iced::Background::Color(fill)),
            border: iced::Border {
                radius: radius.into(),
                ..iced::Border::default()
            },
            ..container::Style::default()
        })
        .into()
}

fn tiles<'a>(ctx: &Ctx<'a>, snapshot: &Snapshot) -> Element<'a, Message> {
    let tiles = Category::ALL
        .into_iter()
        .map(|category| {
            GridTile::new(
                (category, count_text(ctx, snapshot, category)),
                ctx.i18n.t(categories::label(category)),
                false,
            )
        })
        .collect();
    let ctx = *ctx;
    components::tile_grid_with_focus(
        tiles,
        TILE_OPTIONS,
        move |(category, count), _| tile_well(&ctx, *category, count.as_deref()),
        |(category, _)| opens(*category),
        Message::FocusMoved,
        ctx.theme,
    )
}

/// The rows: one per category, its colour square, its name, its count at
/// the end. Tab walks them; a press opens the category.
fn list<'a>(ctx: &Ctx<'a>, snapshot: &Snapshot) -> Element<'a, Message> {
    let theme = ctx.theme;
    let side = ROW_GLYPH + 2.0 * theme.spacing().xxs;
    let rows = Category::ALL
        .into_iter()
        .map(|category| {
            let count: Element<'a, Message> = match count_text(ctx, snapshot, category) {
                Some(count) => caption_secondary(&count, theme),
                None => Space::new().into(),
            };
            components::list_row_pressable(
                RowLeading::element(
                    categories::tinted_tile(theme, category, ROW_GLYPH, Length::Fixed(side)),
                    side,
                ),
                ctx.i18n.t(categories::label(category)),
                None,
                count,
                Some(opens(category)),
                theme,
            )
        })
        .collect();
    components::grouped_list_leading(rows, side, theme)
}

/// While the catalog is built: the posters' room at its final size (what
/// Discover shows without editorial data), and the line that says why.
/// Never an empty page.
fn loading<'a>(ctx: &Ctx<'a>) -> Element<'a, Message> {
    let theme = ctx.theme;
    let placeholder = components::reflow_grid(
        Category::ALL
            .map(|_| {
                skeleton_block(
                    Length::Fill,
                    Length::Fixed(POSTER_HEIGHT),
                    theme.radii().large,
                    ctx.phase,
                    theme,
                )
            })
            .into(),
        ReflowGridOptions {
            min_item_width: POSTER_MIN_WIDTH,
            max_columns: POSTER_COLUMNS,
            spacing: None,
        },
        theme,
    );
    page::preparing(ctx, placeholder)
}

/// The ten categories as `look` draws them.
fn categories_in<'a>(ctx: &Ctx<'a>, snapshot: &Snapshot, look: Categories) -> Element<'a, Message> {
    match look {
        Categories::Posters => posters(ctx, snapshot),
        Categories::Tiles => tiles(ctx, snapshot),
        Categories::List => list(ctx, snapshot),
    }
}

/// Why the showcase is empty, over the categories: the sentence, and with
/// a list missing « Mettre à jour », which only opens the Updates screen.
fn gap_line<'a>(ctx: &Ctx<'a>, gap: ShowcaseGap) -> Element<'a, Message> {
    let theme = ctx.theme;
    match gap {
        ShowcaseGap::ListsMissing => column![
            page::note(&ctx.i18n.t(keys::DISCOVER_EMPTY_LISTS_MISSING), theme),
            primitives::button(
                ctx.i18n.t(keys::DISCOVER_EMPTY_UPDATE),
                ButtonVariant::Secondary,
                Message::Navigate(Route::Updates, None),
                theme,
            ),
        ]
        .spacing(theme.spacing().sm)
        .into(),
        ShowcaseGap::NoSelection => {
            page::note(&ctx.i18n.t(keys::DISCOVER_EMPTY_NO_SELECTION), theme)
        }
    }
}

/// Discover, in `layout`, its cards' pills as `pill` says.
pub fn view<'a>(
    ctx: &Ctx<'a>,
    catalog: Catalog<'a>,
    layout: Layout,
    pill: Pill,
) -> Element<'a, Message> {
    let Some(snapshot) = catalog.ready() else {
        return match catalog {
            Catalog::Loading => loading(ctx),
            Catalog::Ready(_) | Catalog::Unavailable => page::unavailable(ctx),
        };
    };
    let mut screen = column![].spacing(ctx.theme.spacing().lg);
    if !snapshot.has_app_details() {
        screen = screen.push(page::details_missing(ctx));
    }
    let showcase = showcase::Showcase::of(snapshot);
    if showcase.is_empty() {
        if let Some(why) = snapshot.showcase_gap {
            screen = screen.push(gap_line(ctx, why));
        }
        return screen
            .push(categories_in(ctx, snapshot, Categories::Posters))
            .into();
    }
    let (body, look) = match layout {
        Layout::Hero => (
            looks::hero(ctx, snapshot, &showcase, pill),
            Categories::Tiles,
        ),
        Layout::Magazine => (
            looks::magazine(ctx, snapshot, &showcase, pill),
            Categories::List,
        ),
        Layout::Mosaic => (
            looks::mosaic(ctx, snapshot, &showcase, pill),
            Categories::Posters,
        ),
    };
    screen
        .push(body)
        .push(parts::section(
            ctx.i18n.t(keys::DISCOVER_CATEGORIES),
            categories_in(ctx, snapshot, look),
            ctx.theme,
        ))
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_discover_variant_defaults_to_the_hero() {
        assert_eq!(Layout::from_variant(None), Layout::Hero);
        assert_eq!(Layout::from_variant(Some("hero")), Layout::Hero);
        assert_eq!(Layout::from_variant(Some("magazine")), Layout::Magazine);
        assert_eq!(Layout::from_variant(Some("mosaic")), Layout::Mosaic);
        #[cfg(debug_assertions)]
        assert_eq!(Layout::VARIANTS, ["hero", "magazine", "mosaic"]);
    }

    #[test]
    fn an_unknown_value_is_the_hero() {
        assert_eq!(Layout::from_variant(Some("posters")), Layout::Hero);
        assert_eq!(Layout::from_variant(Some("carousel")), Layout::Hero);
    }

    /// A card, a tile and a row of a category all lead to the category.
    #[test]
    fn a_press_opens_the_category() {
        for category in Category::ALL {
            assert!(
                matches!(opens(category), Message::Navigate(Route::Category(c), None) if c == category)
            );
        }
    }
}
