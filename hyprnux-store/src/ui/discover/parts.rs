//! The pieces Discover's looks are made of, all drawn from hyprnux-ui
//! components: a section's title, a story (a featured app or a collection
//! on a band of its own colour), an app's poster, a shelf that scrolls
//! sideways, and a ranked row. Every colour comes from the theme or from an
//! app's own icon (its tint), never a fixed one.

use hyprnux_ui::components::{
    self, app_card_poster, band_ink, tinted_band, AppCardContent, AppCardOptions, BandOptions,
    CardLayout,
};
use hyprnux_ui::theme::HyprnuxTheme;
use hyprnux_ui::tint::Tint;
use iced::widget::{column, container, row, text, Space};
use iced::{Element, Length, Padding};

use super::super::cards::{self, Pill, Style};
use super::super::categories;
use super::super::history::Route;
use super::super::package_id;
use super::super::page::Ctx;
use crate::app::Message;
use crate::catalog::snapshot::{Item, Snapshot};

/// A featured app's icon on its story, in logical px: the size AppStream
/// ships at most (128), never enlarged.
pub const STORY_ICON: f32 = 128.0;
/// A smaller story's icon (a magazine's second row, a mosaic's tile).
pub const STORY_ICON_SMALL: f32 = 96.0;
/// A poster's icon.
pub const POSTER_ICON: f32 = 80.0;
/// A poster's width on a shelf: its name, its category and its pill on
/// one band without cutting a name like « Thunderbird ».
pub const POSTER_WIDTH: f32 = 260.0;
/// The most apps on a collection's story.
pub const COLLECTION_ROWS: usize = 3;
/// A story's width on a sideways shelf: wide enough for a headline on two
/// lines beside the icon, narrow enough that the next one shows.
pub const STORY_WIDTH: f32 = 640.0;
/// A story's height, so the stories of one row line up.
pub const STORY_HEIGHT: f32 = 280.0;
pub const STORY_HEIGHT_SMALL: f32 = 220.0;

/// Where pressing `item` leads: its page.
pub fn opens(item: &Item) -> Message {
    Message::Navigate(Route::App(item.id.clone()), None)
}

/// A section's title: the screen's text, larger and heavier than a card's.
pub fn title<'a>(label: String, theme: &HyprnuxTheme) -> Element<'a, Message> {
    text(label)
        .font(theme.text_at_weight(theme.typography().weights.semibold))
        .size(theme.typography().heading_large)
        .style(theme.text_style(theme.colors().text_primary))
        .into()
}

/// A section: its title over its content.
pub fn section<'a>(
    label: String,
    content: Element<'a, Message>,
    theme: &HyprnuxTheme,
) -> Element<'a, Message> {
    column![title(label, theme), content]
        .spacing(theme.spacing().sm)
        .into()
}

/// The name of `item`'s first category, for a line under its name.
pub fn category_of(ctx: &Ctx<'_>, item: &Item) -> Option<String> {
    item.categories
        .first()
        .map(|category| ctx.i18n.t(categories::label(*category)))
}

/// The tint of a story or a poster when the icon has none (still loading,
/// or no colour of its own): the colour of the app's first category, else
/// the window's neutral tint.
fn fallback_tint(item: &Item, theme: &HyprnuxTheme) -> Tint {
    item.categories.first().map_or_else(
        || hyprnux_ui::tint::neutral(theme),
        |category| categories::poster_tint(*category, theme),
    )
}

/// The install pill of a card that draws its own (a poster): the one
/// `cards::card` puts at the end of a tile, with the same rules and the
/// app's last action shown on it; `None` where that card has none.
pub fn pill<'a>(ctx: &Ctx<'a>, item: &Item, wanted: Pill) -> Option<Element<'a, Message>> {
    cards::pill_button(ctx, item, wanted, &opens(item))
}

/// `item` as a poster: its icon on the gradient of its own colour, its name
/// and, under it, its package and category on the band at the foot, the pill
/// at its end.
pub fn poster<'a>(ctx: &Ctx<'a>, item: &'a Item, pill_look: Pill) -> Element<'a, Message> {
    let theme = ctx.theme;
    let (icon, tint) = ctx.icons.app_icon_tinted(
        &item.name,
        item.stock_icon.as_ref().map(|name| name.as_str()),
        item.cached_icons.as_ref(),
        POSTER_ICON,
        theme,
    );
    app_card_poster(
        AppCardContent {
            icon,
            title: item.name.clone(),
            caption: None,
            summary: package_id::poster_summary(
                package_id::identifier(ctx, item),
                category_of(ctx, item),
            ),
            badges: Vec::new(),
            trailing: pill(ctx, item, pill_look),
        },
        AppCardOptions {
            backdrop: Some(tint.unwrap_or_else(|| fallback_tint(item, theme))),
            ..AppCardOptions::default()
        },
        opens(item),
        theme,
    )
}

/// `item`'s tile, as every list draws it (the mark of a pick included).
pub fn tile<'a>(ctx: &Ctx<'a>, item: &'a Item, pill_look: Pill) -> Element<'a, Message> {
    cards::card(
        ctx,
        item,
        Style {
            layout: CardLayout::Tile,
            pill: pill_look,
            size: false,
            anchored: false,
        },
    )
}

/// `item`'s row, as every list draws it.
pub fn row_card<'a>(ctx: &Ctx<'a>, item: &'a Item, pill_look: Pill) -> Element<'a, Message> {
    cards::card(
        ctx,
        item,
        Style {
            layout: CardLayout::Row,
            pill: pill_look,
            size: false,
            anchored: false,
        },
    )
}

/// `cards` on one line that scrolls sideways and that Left and Right walk,
/// each `width` wide, the scrollbar under them.
pub fn shelf<'a>(
    cards: Vec<Element<'a, Message>>,
    width: f32,
    theme: &HyprnuxTheme,
) -> Element<'a, Message> {
    let cards = cards
        .into_iter()
        .map(|card| container(card).width(Length::Fixed(width)).into());
    components::shelf_keys(
        components::themed_scrollable_horizontal(
            container(row(cards).spacing(theme.spacing().md)).padding(Padding {
                bottom: theme.sizing().scrollbar_width + theme.spacing().xs,
                ..Padding::ZERO
            }),
            theme,
        ),
        theme,
    )
}

/// How big a story is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Size {
    /// The page's opening story, [`STORY_HEIGHT`] tall.
    Large,
    /// One of a row of stories, [`STORY_HEIGHT_SMALL`] tall so the row
    /// lines up.
    Small,
    /// One of a column's stories (the mosaic): as tall as its content, so
    /// a narrow column never cuts it.
    Column,
}

/// A featured app as a story: on a band of its icon's colour, the overline
/// (« À la une »), its tagline as the headline (else its name), and its row
/// card (its name and summary) to open or install it; its icon large at
/// the end.
pub fn story<'a>(
    ctx: &Ctx<'a>,
    snapshot: &'a Snapshot,
    at: usize,
    size: Size,
    pill_look: Pill,
) -> Element<'a, Message> {
    let theme = ctx.theme;
    let item = &snapshot.items[at];
    let icon_side = match size {
        Size::Large => STORY_ICON,
        Size::Small | Size::Column => STORY_ICON_SMALL,
    };
    let (icon, tint) = ctx.icons.app_icon_tinted(
        &item.name,
        item.stock_icon.as_ref().map(|name| name.as_str()),
        item.cached_icons.as_ref(),
        icon_side,
        theme,
    );
    let tint = tint.unwrap_or_else(|| fallback_tint(item, theme));
    let ink = band_ink(Some(tint), theme);
    let headline = tagline(snapshot, at).unwrap_or_else(|| item.name.clone());
    let typography = theme.typography();
    let (headline_size, height) = match size {
        Size::Large => (typography.display, Some(STORY_HEIGHT)),
        Size::Small => (typography.heading_large, Some(STORY_HEIGHT_SMALL)),
        Size::Column => (typography.heading_large, None),
    };
    let words = column![
        overline(
            ctx.i18n.t(crate::i18n::keys::DISCOVER_FEATURED),
            ink.secondary,
            theme
        ),
        text(headline)
            .font(theme.text_at_weight(typography.weights.semibold))
            .size(headline_size)
            .style(theme.text_style(ink.primary)),
    ]
    .spacing(theme.spacing().xxs)
    .width(Length::Fill);
    let top = row![words, icon]
        .spacing(theme.spacing().md)
        .align_y(iced::Alignment::Start);
    let chip = container(row_card(ctx, item, pill_look)).max_width(420.0);
    // A fixed height puts the card at the foot; a free one right under.
    let body = match height {
        Some(_) => column![
            top,
            Space::new().height(Length::Fill),
            Space::new().height(theme.spacing().md),
            chip
        ]
        .height(Length::Fill),
        None => column![top, chip].spacing(theme.spacing().md),
    };
    tinted_band(
        body,
        Some(tint),
        BandOptions {
            height,
            ..BandOptions::default()
        },
        theme,
    )
}

/// A collection as a story: on the band of its first app's colour, the
/// overline (« Notre sélection »), its title, and its first apps as rows to
/// open or install them.
pub fn collection_story<'a>(
    ctx: &Ctx<'a>,
    snapshot: &'a Snapshot,
    shelf: &super::showcase::Shelf,
    pill_look: Pill,
) -> Element<'a, Message> {
    let theme = ctx.theme;
    let tint = shelf
        .items
        .first()
        .map(|at| {
            let item = &snapshot.items[*at];
            ctx.icons
                .app_icon_tinted::<Message>(
                    &item.name,
                    item.stock_icon.as_ref().map(|name| name.as_str()),
                    item.cached_icons.as_ref(),
                    theme.sizing().app_card_row_icon,
                    theme,
                )
                .1
                .unwrap_or_else(|| fallback_tint(item, theme))
        })
        .unwrap_or_else(|| hyprnux_ui::tint::neutral(theme));
    let ink = band_ink(Some(tint), theme);
    let rows = shelf
        .items
        .iter()
        .take(COLLECTION_ROWS)
        .map(|at| row_card(ctx, &snapshot.items[*at], pill_look));
    tinted_band(
        column![
            overline(
                ctx.i18n.t(crate::i18n::keys::DISCOVER_COLLECTION),
                ink.secondary,
                theme
            ),
            text(shelf.title.clone())
                .font(theme.text_at_weight(theme.typography().weights.semibold))
                .size(theme.typography().heading_large)
                .style(theme.text_style(ink.primary)),
            Space::new().height(theme.spacing().xs),
            column(rows).spacing(theme.spacing().xxs),
        ]
        .spacing(theme.spacing().xxs),
        Some(tint),
        BandOptions::default(),
        theme,
    )
}

/// The editorial tagline of the item at `at`, in the snapshot's language.
pub fn tagline(snapshot: &Snapshot, at: usize) -> Option<String> {
    snapshot
        .editorial
        .taglines
        .get(&at)?
        .get(&snapshot.lang)
        .cloned()
}

/// The small capitals over a story's headline.
fn overline<'a>(label: String, ink: iced::Color, theme: &HyprnuxTheme) -> Element<'a, Message> {
    text(label.to_uppercase())
        .font(theme.font_at_weight(
            hyprnux_ui::theme::FontRole::Small,
            theme.typography().weights.semibold,
        ))
        .size(theme.typography().caption)
        .style(theme.text_style(ink))
        .into()
}

/// A ranked row: the rank, large and quiet, then `item`'s row card.
pub fn ranked<'a>(
    ctx: &Ctx<'a>,
    rank: usize,
    item: &'a Item,
    pill_look: Pill,
) -> Element<'a, Message> {
    let theme = ctx.theme;
    row![
        container(
            text(rank.to_string())
                .font(theme.text_at_weight(theme.typography().weights.semibold))
                .size(theme.typography().heading_large)
                .style(theme.text_style(theme.colors().text_tertiary)),
        )
        .width(Length::Fixed(theme.typography().heading_large * 1.5))
        .align_x(iced::alignment::Horizontal::Center),
        row_card(ctx, item, pill_look),
    ]
    .spacing(theme.spacing().xs)
    .align_y(iced::Alignment::Center)
    .into()
}
