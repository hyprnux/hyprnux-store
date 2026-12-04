//! Discover's three looks (the `discover` variant), each built from the
//! same [`Showcase`] and the same [`parts`](super::parts).

use hyprnux_ui::components::{self, ReflowGridOptions};
use iced::widget::column;
use iced::Element;

use super::parts::{self, Size};
use super::showcase::Showcase;
use crate::app::Message;
use crate::catalog::snapshot::{Item, Snapshot};
use crate::i18n::keys;
use crate::i18n::Key;
use crate::ui::cards::{self, Pill, Style};
use crate::ui::page::{self, Ctx};
use crate::ui::refine::Meta;

/// Two columns of stories, each at least this wide.
const STORY_GRID: ReflowGridOptions = ReflowGridOptions {
    min_item_width: 420.0,
    max_columns: 2,
    spacing: None,
};

/// The mosaic's columns: at least this wide (room for a story's card),
/// at most three.
const MOSAIC_MIN_WIDTH: f32 = 400.0;
const MOSAIC_COLUMNS: usize = 3;

/// How a shelf draws one of its apps.
type Draw<'a> = fn(&Ctx<'a>, &'a Item, Pill) -> Element<'a, Message>;

/// The most popular apps ranked in the magazine.
const RANKED_MAX: usize = 10;

/// `item`'s feature card, not the one Back focuses.
fn feature<'a>(ctx: &Ctx<'a>, item: &'a Item, pill: Pill) -> Element<'a, Message> {
    cards::feature_card(
        ctx,
        item,
        Style {
            layout: components::CardLayout::Tile,
            pill,
            size: false,
            anchored: false,
        },
        &Meta::default(),
    )
}

/// The featured apps as large stories: one alone fills the width, more go
/// on a sideways shelf; then a shelf per list: the picks as posters, the
/// popular and new apps as tiles, each collection as feature cards.
pub fn hero<'a>(
    ctx: &Ctx<'a>,
    snapshot: &'a Snapshot,
    showcase: &Showcase,
    pill: Pill,
) -> Element<'a, Message> {
    let theme = ctx.theme;
    let tile_width = theme.sizing().app_card_tile_width;
    let mut screen = column![].spacing(theme.spacing().lg);
    match showcase.featured.as_slice() {
        [] => {}
        [only] => screen = screen.push(parts::story(ctx, snapshot, *only, Size::Large, pill)),
        many => {
            let stories = many
                .iter()
                .map(|at| parts::story(ctx, snapshot, *at, Size::Large, pill))
                .collect();
            screen = screen.push(parts::shelf(stories, parts::STORY_WIDTH, theme));
        }
    }
    let item = |at: &usize| -> &'a Item { &snapshot.items[*at] };
    let lists: [(Key, &[usize], Draw<'a>, f32); 3] = [
        (
            keys::DISCOVER_PICKS,
            &showcase.picks,
            parts::poster,
            parts::POSTER_WIDTH,
        ),
        (
            keys::DISCOVER_POPULAR,
            &showcase.popular,
            parts::tile,
            tile_width,
        ),
        (keys::DISCOVER_NEW, &showcase.new, parts::tile, tile_width),
    ];
    for (label, list, draw, width) in lists {
        if list.is_empty() {
            continue;
        }
        let cards = list.iter().map(|at| draw(ctx, item(at), pill)).collect();
        screen = screen.push(parts::section(
            ctx.i18n.t(label),
            parts::shelf(cards, width, theme),
            theme,
        ));
    }
    for collection in &showcase.collections {
        let cards = collection
            .items
            .iter()
            .map(|at| feature(ctx, item(at), pill))
            .collect();
        screen = screen.push(parts::section(
            collection.title.clone(),
            parts::shelf(cards, page::FEATURE_MIN_WIDTH, theme),
            theme,
        ));
    }
    screen.into()
}

/// One large story, then two columns of the other featured apps and the
/// collections as stories, the picks as feature cards, the popular apps
/// ranked in rows and the new ones as tiles.
pub fn magazine<'a>(
    ctx: &Ctx<'a>,
    snapshot: &'a Snapshot,
    showcase: &Showcase,
    pill: Pill,
) -> Element<'a, Message> {
    let theme = ctx.theme;
    let item = |at: &usize| -> &'a Item { &snapshot.items[*at] };
    let mut screen = column![].spacing(theme.spacing().lg);
    let (first, rest) = match showcase.featured.split_first() {
        Some((first, rest)) => (Some(*first), rest),
        None => (None, &[][..]),
    };
    if let Some(first) = first {
        screen = screen.push(parts::story(ctx, snapshot, first, Size::Large, pill));
    }
    let stories: Vec<Element<'a, Message>> = rest
        .iter()
        .map(|at| parts::story(ctx, snapshot, *at, Size::Small, pill))
        .chain(
            showcase
                .collections
                .iter()
                .map(|collection| parts::collection_story(ctx, snapshot, collection, pill)),
        )
        .collect();
    if !stories.is_empty() {
        screen = screen.push(components::reflow_grid_with_focus(
            stories,
            STORY_GRID,
            Message::FocusMoved,
            theme,
        ));
    }
    if !showcase.picks.is_empty() {
        let cards = showcase
            .picks
            .iter()
            .map(|at| feature(ctx, item(at), pill))
            .collect();
        screen = screen.push(parts::section(
            ctx.i18n.t(keys::DISCOVER_PICKS),
            page::feature_grid(ctx, cards),
            theme,
        ));
    }
    if !showcase.popular.is_empty() {
        let rows = showcase
            .popular
            .iter()
            .take(RANKED_MAX)
            .enumerate()
            .map(|(rank, at)| parts::ranked(ctx, rank + 1, item(at), pill))
            .collect();
        screen = screen.push(parts::section(
            ctx.i18n.t(keys::DISCOVER_POPULAR),
            components::reflow_grid_with_focus(rows, STORY_GRID, Message::FocusMoved, theme),
            theme,
        ));
    }
    if !showcase.new.is_empty() {
        let cards = showcase
            .new
            .iter()
            .map(|at| parts::tile(ctx, item(at), pill))
            .collect();
        screen = screen.push(parts::section(
            ctx.i18n.t(keys::DISCOVER_NEW),
            page::cards_layout(ctx, cards, components::CardLayout::Tile),
            theme,
        ));
    }
    screen.into()
}

/// One wall in columns: the featured apps and the collections as stories,
/// then the picks, the popular and the new apps as posters, each app once.
pub fn mosaic<'a>(
    ctx: &Ctx<'a>,
    snapshot: &'a Snapshot,
    showcase: &Showcase,
    pill: Pill,
) -> Element<'a, Message> {
    let theme = ctx.theme;
    let mut seen: Vec<usize> = Vec::new();
    let mut wall: Vec<Element<'a, Message>> = Vec::new();
    for at in &showcase.featured {
        seen.push(*at);
        wall.push(parts::story(ctx, snapshot, *at, Size::Column, pill));
    }
    for collection in &showcase.collections {
        wall.push(parts::collection_story(ctx, snapshot, collection, pill));
        seen.extend(collection.items.iter().take(parts::COLLECTION_ROWS));
    }
    for at in showcase
        .picks
        .iter()
        .chain(&showcase.popular)
        .chain(&showcase.new)
    {
        if seen.contains(at) {
            continue;
        }
        seen.push(*at);
        wall.push(parts::poster(ctx, &snapshot.items[*at], pill));
    }
    components::masonry(wall, MOSAIC_MIN_WIDTH, MOSAIC_COLUMNS, theme)
}
