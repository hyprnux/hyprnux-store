//! The results of a search.
//!
//! [`find`] asks the snapshot's index and sorts what it answers into what
//! the screen shows: apps first (and a system component found by its exact
//! name, which the index ranks among them), then tools, then « Plus de
//! résultats », folded. The sort and the filters of a [`ListQuery`] apply to
//! every match, then at most [`MAIN_LIMIT`] of each list are kept. [`view`]
//! draws them, as one row per app with its license as a badge (and in
//! Advanced its source).
//!
//! While the AUR is shown (`sources.aur.browse`, or `sources.aur.enabled`),
//! the AUR's apps that match come last, under their own header and each with
//! the « Communauté, non vérifiée par Hyprnux » badge ([`find_at`]): in
//! Advanced always, in Basic only while `sources.aur.enabled` is on
//! ([`Level::sees_community`]). While their catalogue loads, or when its
//! check failed, that header shows what the check says instead
//! ([`page::community_state`]), at the same levels.
//!
//! With filters on and nothing kept, the screen says so, offers to take each
//! filter off with what that gives, and shows the first few apps the widest
//! widening would list ([`Suggested`]).

use std::collections::HashSet;

use hyprnux_ui::components::{self, CardLayout};
use hyprnux_ui::icons::IconName;
use hyprnux_ui::primitives;
use iced::widget::column;
use iced::Element;

use super::cards::{self, Pill, Style};
use super::level::Level;
use super::page::{self, Catalog, Ctx};
use super::refine::{self, Bar};
use crate::app::Message;
use crate::catalog::listing::{Counts, FilterKind, ListQuery, Listing, Widen};
use crate::catalog::search::Disclosure;
use crate::catalog::snapshot::Snapshot;
use crate::catalog::Kind;
use crate::i18n::keys;
use crate::ui::history::Route;

/// The most results in the main list (and in each of the others).
pub const MAIN_LIMIT: usize = 120;

/// How the results are laid out (the `results` variant).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Layout {
    #[default]
    Rows,
    Tiles,
}

impl Layout {
    /// The variant's values, first is the default.
    #[cfg(debug_assertions)]
    pub const VARIANTS: &'static [&'static str] = &["rows", "tiles"];

    pub fn from_variant(value: Option<&str>) -> Self {
        match value {
            Some("tiles") => Self::Tiles,
            _ => Self::Rows,
        }
    }

    fn cards(self) -> CardLayout {
        match self {
            Self::Rows => CardLayout::Row,
            Self::Tiles => CardLayout::Tile,
        }
    }
}

/// How many apps an empty result suggests.
pub const SUGGESTED: usize = 3;

/// What an empty result with filters on offers to look at: the first apps
/// that taking off the filter with the most results would show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suggested {
    /// The filter that would come off.
    pub filter: FilterKind,
    /// How many results that gives in all.
    pub results: usize,
    /// At most [`SUGGESTED`] of them, in the sort asked.
    pub items: Vec<usize>,
}

/// The items a search found, as indexes into the snapshot's items.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Found {
    pub apps: Vec<usize>,
    pub tools: Vec<usize>,
    /// System components and the rest, folded under « Plus de résultats ».
    pub more: Vec<usize>,
    /// How many documents the index matched, before the filters and the
    /// limit. The screen's numbers read [`Counts`]: its `candidates` is this
    /// same count unless the snapshot lacks a matched id.
    pub matched: usize,
    /// The numbers of the filters window, over every match (not only the
    /// ones kept in the lists).
    pub counts: Counts,
    /// For each filter that is on, how many matches there would be without
    /// it.
    pub widen: Vec<Widen>,
    /// Only when the filters leave nothing of what matched.
    pub suggested: Option<Suggested>,
    /// The AUR's apps found (when the level sees them), as indexes into the
    /// snapshot's community items, at most [`MAIN_LIMIT`].
    pub community: Vec<usize>,
}

impl Found {
    /// What Enter opens and Down reaches: the first app, else the first tool,
    /// else the first folded result (the list when nothing else is).
    pub fn first(&self) -> Option<usize> {
        self.apps
            .first()
            .or(self.tools.first())
            .or(self.more.first())
            .copied()
    }

    /// No result of the system's own (the AUR's may remain).
    pub fn is_empty(&self) -> bool {
        self.apps.is_empty() && self.tools.is_empty() && self.more.is_empty()
    }

    /// No result at all.
    pub fn is_none(&self) -> bool {
        self.is_empty() && self.community.is_empty()
    }
}

/// What `query` finds in `snapshot`, in Basic: system components only on
/// an exact name, sorted by relevance, no filter (the tests' plain search;
/// the app always asks [`find_with`]).
#[cfg(test)]
pub fn find(snapshot: &Snapshot, query: &str) -> Found {
    find_with(
        snapshot,
        query,
        &ListQuery::new(crate::catalog::listing::Context::Search),
    )
}

/// [`find`] with a sort and filters. The filters apply to every document
/// that matched, and only then do the lists stop at [`MAIN_LIMIT`]: a match
/// the filters keep is never lost to the limit. The main list (apps and
/// tools together) and the folded rest are each cut at the limit, in the
/// order asked.
pub fn find_with(snapshot: &Snapshot, query: &str, list: &ListQuery) -> Found {
    let results = snapshot.search.search(query, Disclosure::Basic, usize::MAX);
    let at = |id: &_| snapshot.by_id.get(id).copied();
    let main: Vec<usize> = results.main.iter().filter_map(|hit| at(&hit.id)).collect();
    let more: Vec<usize> = results.more.iter().filter_map(|hit| at(&hit.id)).collect();
    let in_more: HashSet<usize> = more.iter().copied().collect();
    let candidates: Vec<usize> = main.iter().chain(&more).copied().collect();
    let listing = snapshot.list(list, &candidates);

    let (rest, mut kept): (Vec<usize>, Vec<usize>) =
        listing.items.iter().partition(|at| in_more.contains(*at));
    kept.truncate(MAIN_LIMIT);
    let suggested = suggest(snapshot, list, &candidates, &in_more, &listing);
    let mut found = Found {
        matched: results.matched,
        counts: listing.counts,
        widen: listing.widen,
        suggested,
        ..Found::default()
    };
    for at in kept {
        match snapshot.items[at].kind {
            Kind::Tool => found.tools.push(at),
            Kind::Application | Kind::System => found.apps.push(at),
        }
    }
    found.more = rest;
    found.more.truncate(MAIN_LIMIT);
    // Without any app details every hit is a package, and « Plus de
    // résultats » would be the whole answer, folded: they are the answer.
    if !snapshot.has_app_details() {
        let rest = std::mem::take(&mut found.more);
        found.apps.extend(rest);
    }
    found
}

/// [`find_with`] at `level`: with the AUR's apps the snapshot carries (the
/// AUR shown), those that match too, under the same sort and filters, after
/// everything else. Advanced searches them; Basic only with `aur_on`
/// (`sources.aur.enabled`: [`Level::sees_community`]).
pub fn find_at(
    snapshot: &Snapshot,
    query: &str,
    list: &ListQuery,
    level: Level,
    aur_on: bool,
) -> Found {
    let mut found = find_with(snapshot, query, list);
    if let (true, Some(community)) = (level.sees_community(aur_on), snapshot.community.as_deref()) {
        // An AUR app joined to a catalog app is found as that app's card.
        found.community = community.find(query, list, MAIN_LIMIT, &snapshot.links.joined);
    }
    found
}

/// What to suggest when `listing` keeps nothing of the `candidates`: the
/// first apps of the list without the filter that hides the most. The folded
/// rest is not suggested, unless there is no other kind of hit.
fn suggest(
    snapshot: &Snapshot,
    list: &ListQuery,
    candidates: &[usize],
    in_more: &HashSet<usize>,
    listing: &Listing,
) -> Option<Suggested> {
    if !listing.items.is_empty() {
        return None;
    }
    let widest = listing.widest()?;
    let wider = snapshot.list(&list.without(widest.filter), candidates);
    let folded = snapshot.has_app_details();
    let items: Vec<usize> = wider
        .items
        .into_iter()
        .filter(|at| !(folded && in_more.contains(at)))
        .take(SUGGESTED)
        .collect();
    if items.is_empty() {
        return None;
    }
    Some(Suggested {
        filter: widest.filter,
        results: widest.results,
        items,
    })
}

/// What the results screen is dressed with besides the catalog.
#[derive(Clone, Copy)]
pub struct PageLook<'a> {
    pub layout: Layout,
    pub pill: Pill,
    pub level: Level,
    /// The strings of the sort and filters tools: the empty result's too.
    pub bar: &'a Bar,
}

/// The results screen.
pub fn view<'a>(
    ctx: &Ctx<'a>,
    catalog: Catalog<'a>,
    query: &str,
    found: &Found,
    more_open: bool,
    look: PageLook<'a>,
) -> Element<'a, Message> {
    let PageLook {
        layout,
        pill,
        level,
        bar,
    } = look;
    let theme = ctx.theme;
    let snapshot = match catalog {
        Catalog::Loading => return page::preparing(ctx, page::skeleton(ctx, layout.cards(), 6)),
        Catalog::Unavailable => return page::unavailable(ctx),
        Catalog::Ready(snapshot) if snapshot.index_error.is_some() => {
            return page::unavailable(ctx)
        }
        Catalog::Ready(snapshot) => snapshot,
    };
    let style = Style {
        layout: layout.cards(),
        pill,
        size: false,
        anchored: true,
    };
    let list = |indexes: &[usize]| -> Element<'a, Message> {
        let cards = indexes
            .iter()
            .map(|at| {
                let item = &snapshot.items[*at];
                cards::card_with(ctx, item, style, &refine::meta(item, level, ctx.i18n))
            })
            .collect();
        page::cards_layout(ctx, cards, style.layout)
    };

    // While the AUR's catalogue is not there yet (or failed), at the levels
    // that see it, its header and what its check says, last. The window
    // gives no state (`Shown::Quiet`) to a level that does not see it.
    let waiting = page::community_state(ctx, level).map(|state| {
        column![
            components::group_header(&ctx.i18n.t(keys::SEARCH_COMMUNITY), theme),
            state,
        ]
        .spacing(theme.spacing().xs)
    });
    let mut screen = column![].spacing(theme.spacing().md);
    if !snapshot.has_app_details() {
        screen = screen.push(page::details_missing(ctx));
    }
    if found.is_none() {
        // Apps matched and the filters hid them all: not the same as a
        // search that matched nothing.
        let hidden = bar.active > 0 && found.counts.candidates > 0;
        screen = screen.push(if hidden {
            filtered_out(ctx, snapshot, found, look)
        } else {
            none(ctx, query)
        });
        if let Some(waiting) = waiting {
            screen = screen.push(waiting);
        }
        return screen.into();
    }
    // Nothing but folded results: the fold opens by itself and is the list,
    // not a closed header under an empty page.
    if found.apps.is_empty() && found.tools.is_empty() && found.community.is_empty() {
        screen = screen.push(list(&found.more));
        if let Some(waiting) = waiting {
            screen = screen.push(waiting);
        }
        return screen.into();
    }
    if !found.apps.is_empty() {
        screen = screen.push(list(&found.apps));
    }
    if !found.tools.is_empty() {
        screen = screen
            .push(components::group_header(
                &ctx.i18n.t(keys::SEARCH_TOOLS),
                theme,
            ))
            .push(list(&found.tools));
    }
    if !found.more.is_empty() {
        let count = hyprnux_ui::primitives::caption_secondary(&found.more.len().to_string(), theme);
        screen = screen.push(components::group_header_disclosure(
            &ctx.i18n.t(keys::SEARCH_MORE),
            more_open,
            Message::ToggleMoreResults,
            Some(count),
            theme,
        ));
        if more_open {
            screen = screen.push(list(&found.more));
        }
    }
    if let (false, Some(community)) = (found.community.is_empty(), &snapshot.community) {
        let cards = found
            .community
            .iter()
            .map(|at| {
                let item = &community.items[*at];
                cards::card_with(ctx, item, style, &refine::meta(item, level, ctx.i18n))
            })
            .collect();
        screen = screen
            .push(components::group_header(
                &ctx.i18n.t(keys::SEARCH_COMMUNITY),
                theme,
            ))
            .push(page::cards_layout(ctx, cards, style.layout));
    } else if let Some(waiting) = waiting {
        screen = screen.push(waiting);
    }
    screen.into()
}

/// Every match is hidden by the filters: the box that says so with a button
/// per filter, then the first apps the widest widening would show.
fn filtered_out<'a>(
    ctx: &Ctx<'a>,
    snapshot: &'a Snapshot,
    found: &Found,
    look: PageLook<'a>,
) -> Element<'a, Message> {
    let theme = ctx.theme;
    let mut screen = column![refine::no_match(ctx, look.bar)].spacing(theme.spacing().md);
    let suggested = found.suggested.as_ref().filter(|s| !s.items.is_empty());
    if let (Some(suggested), Some(title)) = (suggested, &look.bar.no_match.suggest) {
        let style = Style {
            layout: CardLayout::Tile,
            pill: look.pill,
            size: false,
            anchored: true,
        };
        let cards = suggested
            .items
            .iter()
            .map(|at| {
                let item = &snapshot.items[*at];
                let meta = refine::meta(item, look.level, ctx.i18n);
                cards::feature_card(ctx, item, style, &meta)
            })
            .collect();
        screen = screen
            .push(
                iced::widget::text(title.clone())
                    .size(theme.typography().heading_small)
                    .font(theme.text_at_weight(theme.typography().weights.semibold))
                    .style(theme.text_style(theme.colors().text_primary)),
            )
            .push(page::feature_grid(ctx, cards));
    }
    screen.into()
}

/// Where « Parcourir les catégories » leads: Discover, which shows them.
fn browse() -> Message {
    Message::Navigate(Route::Discover, None)
}

/// Nothing was found: one next step.
fn none<'a>(ctx: &Ctx<'a>, query: &str) -> Element<'a, Message> {
    let theme = ctx.theme;
    let step = primitives::link_button(ctx.i18n.t(keys::SEARCH_NONE_BROWSE), browse(), theme);
    components::empty_state(
        IconName::MagnifyingGlass,
        &ctx.i18n
            .t_with(keys::SEARCH_NONE_TITLE, &[("query", query)]),
        &ctx.i18n.t(keys::SEARCH_NONE_TEXT),
        Some(step),
        theme,
    )
}

#[cfg(test)]
mod tests;
