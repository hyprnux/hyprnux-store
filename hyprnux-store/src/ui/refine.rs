//! Sorting and filtering a category page or a search: what the person chose
//! ([`Refine`]), what the page shows because of it ([`Shown`]), and the
//! tools and chips drawn from both ([`Bar`]).
//!
//! The engine is `catalog::listing`; this module holds no rule of its own
//! about sorts or filters, only how they are worded and laid out.
//!
//! **Why a [`Bar`].** hyprnux-ui's triggers, chips and switches borrow
//! their labels for the life of the frame, so the strings must outlive the
//! `view` call that draws them. The app builds one `Bar` after each update
//! (a few small strings) and keeps it; the views only read it.
//!
//! **The words.** Basic offers « Libre uniquement » and nothing more. It
//! says where the answer comes from, « D’après la licence déclarée »: the
//! store reads what the packager wrote, it does not check a license. An app
//! with no declared license is left out and counted (« N sans information »).
//! Advanced adds the Source filter, shown only when more than one source
//! offers something here (today pacman alone: the row is absent).

use hyprnux_i18n::Locale;
use hyprnux_ui::components::{self, MenuItem, PanelOptions, PopoverAlign};
use hyprnux_ui::icons::IconName;
use hyprnux_ui::primitives::{self, ButtonSize};
use hyprnux_ui::theme::ButtonVariant;
use iced::widget::{column, row};
use iced::{Element, Length};

use super::level::Level;
use super::page::Ctx;
use crate::app::Message;
use crate::catalog::categories::Category;
use crate::catalog::listing::{Context, Counts, FilterKind, ListQuery, Listing, Sort, Widen};
use crate::catalog::snapshot::{Item, ItemSource, Snapshot};
use crate::i18n::{keys, I18n};
use crate::ident::SourceId;

/// One change of the sort or of the filters, as the tools make it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refine {
    Sort(Sort),
    /// « Libre uniquement » on or off.
    FreeOnly(bool),
    /// One source in or out of the Source filter.
    Source(SourceId, bool),
    /// « Choix de Hyprnux » on or off.
    PicksOnly(bool),
    /// One filter off, whatever it holds: a chip's ×, the « sans le filtre »
    /// buttons of an empty result.
    Remove(FilterKind),
    /// Every filter off; the sort stays.
    ResetFilters,
}

impl Refine {
    /// `list` after this change.
    pub fn apply(&self, list: &mut ListQuery) {
        match self {
            Self::Sort(sort) => list.sort = *sort,
            Self::FreeOnly(on) => list.filters.free_only = *on,
            Self::Source(source, on) => {
                if *on {
                    list.filters.sources.insert(*source);
                } else {
                    list.filters.sources.remove(source);
                }
            }
            Self::Remove(FilterKind::Free) => list.filters.free_only = false,
            Self::PicksOnly(on) => list.filters.picks_only = *on,
            Self::Remove(FilterKind::Source) => list.filters.sources.clear(),
            Self::Remove(FilterKind::Picks) => list.filters.picks_only = false,
            Self::ResetFilters => list.filters = Default::default(),
        }
    }
}

/// What a category page lists: the query it was asked for and the engine's
/// answer. Kept by `Browsing`, refreshed whenever one of them changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shown {
    pub query: ListQuery,
    pub listing: Listing,
}

impl Default for Shown {
    fn default() -> Self {
        Self {
            query: ListQuery::new(Context::Category),
            listing: Listing::default(),
        }
    }
}

/// What a [`Bar`] reads of the list it tools: the context (which sorts it
/// offers), the query asked and the engine's numbers. A category page's is
/// [`Shown::basis`]; a search's is made by `Browsing`.
#[derive(Debug, Clone, Copy)]
pub struct Basis<'a> {
    pub context: Context,
    pub query: &'a ListQuery,
    pub counts: &'a Counts,
    pub widen: &'a [Widen],
}

impl Shown {
    /// What the category page's tools read.
    pub fn basis(&self) -> Basis<'_> {
        Basis {
            context: Context::Category,
            query: &self.query,
            counts: &self.listing.counts,
            widen: &self.listing.widen,
        }
    }

    /// The apps and tools of `category` under `query`.
    pub fn of(snapshot: &Snapshot, category: Category, query: &ListQuery) -> Self {
        let listing = snapshot.list(query, &snapshot.by_category[category.index()]);
        Self {
            query: query.clone(),
            listing,
        }
    }
}

/// Which tool of the header is open at the start (QA) or now.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Open {
    /// The Filters window.
    pub filters: bool,
    /// The sort menu, forced open for a debug capture. A real press opens
    /// the menu on its own and is never tracked here.
    pub sort: bool,
}

impl Open {
    /// After the Filters window was asked to open or close.
    pub fn with_filters(self, open: bool) -> Self {
        Self {
            filters: open,
            ..self
        }
    }

    /// After a choice in the sort menu: the menu closes, which ends a QA
    /// capture's forced opening too.
    pub fn after_sort_choice(self) -> Self {
        Self {
            sort: false,
            ..self
        }
    }
}

/// The name of a source, as a filter or a card says it. Source names stay
/// as they are (`docs/copywriting.md`); only Arch's is a sentence.
pub fn source_name(i18n: &I18n, source: SourceId) -> String {
    match source {
        SourceId::Pacman => i18n.t(keys::LIST_ADVANCED_SOURCE_PACMAN),
        SourceId::Aur => "AUR".to_string(),
        SourceId::Flatpak => "Flatpak".to_string(),
        SourceId::Snap => "Snap".to_string(),
        SourceId::AppImage => "AppImage".to_string(),
        SourceId::Apt => "APT".to_string(),
    }
}

/// Where `item` comes from, for Advanced: « Dépôt Arch (extra) ».
fn source_line(item: &Item, i18n: &I18n) -> Option<String> {
    item.sources
        .first()
        .map(|offer| offer_source_label(offer, i18n))
}

/// Where one offer comes from, for Advanced: « Dépôt Arch (extra) », or the
/// source's name when it has no repositories.
pub(super) fn offer_source_label(offer: &ItemSource, i18n: &I18n) -> String {
    if offer.source == SourceId::Pacman && !offer.repos.is_empty() {
        let repos: Vec<&str> = offer.repos.iter().map(|repo| repo.as_str()).collect();
        return i18n.t_with(
            keys::LIST_ADVANCED_SOURCE_PACMAN_REPO,
            &[("repo", &repos.join(", "))],
        );
    }
    source_name(i18n, offer.source)
}

/// What a card says under its summary: the license its packager declared,
/// and in Advanced where it comes from.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Meta {
    pub source: Option<String>,
    pub license: Option<String>,
}

impl Meta {
    /// The parts to show, in order: the source, then the license.
    pub fn parts(&self) -> impl Iterator<Item = &str> {
        self.source.iter().chain(&self.license).map(String::as_str)
    }
}

/// The [`Meta`] of `item` at `level`; the license is [`license_line`].
pub fn meta(item: &Item, level: Level, i18n: &I18n) -> Meta {
    Meta {
        source: level
            .is_advanced()
            .then(|| source_line(item, i18n))
            .flatten(),
        license: license_line(item, level, i18n),
    }
}

/// The license on a card. Advanced gives the packager's own short text, and
/// nothing for an item that declares none.
/// Basic claims no more and no less than was declared: nothing declared is
/// « not specified », a license that is only « custom » (or a `LicenseRef`)
/// is a custom license, and any other declared license keeps its short
/// text, even one the classifier could not place.
pub(super) fn license_line(item: &Item, level: Level, i18n: &I18n) -> Option<String> {
    if level.is_advanced() {
        return item.license.as_ref().map(|license| license.text.clone());
    }
    Some(match &item.license {
        None => i18n.t(keys::LIST_LICENSE_UNSPECIFIED),
        Some(license) if license.custom => i18n.t(keys::LIST_LICENSE_CUSTOM),
        Some(license) => license.text.clone(),
    })
}

/// The label of a sort, in the menu and on its trigger.
fn sort_name(i18n: &I18n, sort: Sort) -> String {
    i18n.t(match sort {
        Sort::Relevance => keys::LIST_SORT_RELEVANCE,
        Sort::Name => keys::LIST_SORT_NAME,
        Sort::Updated => keys::LIST_SORT_UPDATED,
    })
}

/// The Free row of the Filters window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FreeRow {
    pub on: bool,
    pub label: String,
    /// Where the answer comes from, and how many apps have none.
    pub note: String,
}

/// The Source row (Advanced, and only with a choice to make).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceRow {
    pub title: String,
    pub tag: String,
    /// Each source offered, whether it is chosen, and its label with how
    /// many apps it would keep.
    pub options: Vec<(SourceId, bool, String)>,
}

/// The « Choix de Hyprnux » switch of the toolbar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PicksTool {
    pub on: bool,
    pub label: String,
    /// The plain sentence on hover: a recommendation, nothing more.
    pub about: String,
}

/// What an empty result with filters on says and offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoMatch {
    pub title: String,
    /// A line under the title; empty where the title says enough.
    pub hint: String,
    /// One button per filter that is on: take it off, and see how many apps
    /// that gives.
    pub widen: Vec<(Refine, String)>,
    /// The title over the apps the widest widening suggests (a search's
    /// empty result): « Sans « Libre uniquement » ».
    pub suggest: Option<String>,
}

/// Everything the sort menu, the Filters window, the chips and the empty
/// result draw, resolved to strings and flags. See the module docs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bar {
    /// What the Bar was built from ([`Bar::is_built_from`]).
    inputs: Inputs,
    context: Context,
    pub sort: Sort,
    pub sort_prefix: String,
    pub sort_value: String,
    pub sort_options: Vec<(Sort, String)>,
    pub filters_label: String,
    /// How many filters are on: the badge of the Filters button.
    pub active: u32,
    pub free: FreeRow,
    pub sources: Option<SourceRow>,
    /// The toolbar's « Choix de Hyprnux » switch; `None` while the snapshot
    /// holds no pick (nothing to filter, so no switch).
    pub picks: Option<PicksTool>,
    /// One chip per filter that is on, under the title.
    pub chips: Vec<(Refine, String)>,
    /// « Ajouter un filtre » after the chips (a search with a filter on):
    /// it opens the Filters window.
    pub add: Option<String>,
    /// « Sans « Libre uniquement » : 12 résultats »: the link after the
    /// chips that takes off the filter that hides the most (a search that
    /// keeps some results, and fewer than that gives).
    pub widen_link: Option<(Refine, String)>,
    pub reset: String,
    pub done: String,
    pub no_match: NoMatch,
    pub open: Open,
}

/// What a [`Bar`] is made of, to tell when it need not be made again: the
/// language and the region its numbers follow, the level, the open tools, and of the page's list the query,
/// the counts and the widenings (its items change nothing in the Bar).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Inputs {
    speech: (Locale, Locale),
    level: Level,
    open: Open,
    context: Context,
    query: ListQuery,
    counts: Counts,
    widen: Vec<Widen>,
}

impl Inputs {
    fn of(i18n: &I18n, level: Level, basis: Basis<'_>, open: Open) -> Self {
        Self {
            speech: i18n.speech(),
            level,
            open,
            context: basis.context,
            query: basis.query.clone(),
            counts: basis.counts.clone(),
            widen: basis.widen.to_vec(),
        }
    }
}

impl Bar {
    /// Whether [`Bar::new`] with these arguments would build this very
    /// Bar: an update that changed none of them (a skeleton tick, an icon
    /// that arrived) keeps it.
    pub fn is_built_from(&self, i18n: &I18n, level: Level, basis: Basis<'_>, open: Open) -> bool {
        self.inputs == Inputs::of(i18n, level, basis, open)
    }

    pub fn new(i18n: &I18n, level: Level, basis: Basis<'_>, open: Open) -> Self {
        let Basis {
            context,
            query,
            counts,
            ..
        } = basis;
        let filters = &query.filters;
        let free_label = i18n.t(keys::LIST_FILTERS_FREE);
        let declared = i18n.t(keys::LIST_FILTERS_FREE_BASIS);
        let note = if counts.no_info > 0 {
            let unknown = i18n.t_count(keys::LIST_FILTERS_FREE_UNKNOWN, counts.no_info as u64);
            format!("{declared} · {unknown}")
        } else {
            declared
        };
        let source_title = i18n.t(keys::LIST_ADVANCED_SOURCE_TITLE);

        let sources = (level.is_advanced() && counts.offers_source_choice()).then(|| SourceRow {
            title: source_title.clone(),
            tag: i18n.t(keys::LIST_ADVANCED_TAG),
            options: counts
                .by_source
                .iter()
                .map(|(source, kept)| {
                    let label = format!(
                        "{} {}",
                        source_name(i18n, *source),
                        i18n.format_number(*kept as u64)
                    );
                    (*source, filters.sources.contains(source), label)
                })
                .collect(),
        });

        // A filter that is on has a chip whatever the level: it hides apps,
        // so it must be seen and removable.
        let mut chips = Vec::new();
        if filters.free_only {
            chips.push((Refine::FreeOnly(false), free_label.clone()));
        }
        for source in &filters.sources {
            chips.push((Refine::Source(*source, false), source_name(i18n, *source)));
        }
        let picks_label = i18n.t(keys::PICK_FILTER);
        if filters.picks_only {
            chips.push((Refine::PicksOnly(false), picks_label.clone()));
        }

        let filter_name = |kind| match kind {
            FilterKind::Free => free_label.clone(),
            FilterKind::Source => source_title.clone(),
            FilterKind::Picks => picks_label.clone(),
        };
        let without = |widen: &Widen| {
            let count = if context == Context::Search {
                keys::LIST_RESULTS
            } else {
                keys::CATEGORY_COUNT
            };
            let results = i18n.t_count(count, widen.results as u64);
            let label = i18n.t_with(
                keys::LIST_NO_MATCH_WITHOUT,
                &[
                    ("filter", &filter_name(widen.filter)),
                    ("results", &results),
                ],
            );
            (Refine::Remove(widen.filter), label)
        };
        let widen = basis.widen.iter().map(without).collect();
        let widest = Widen::widest(basis.widen);
        let searching = context == Context::Search;
        // The toolbar's switch: there are picks to keep, or the filter is on
        // already (the snapshot changed under it) and must stay reachable.
        let picks = (counts.picks_offered || filters.picks_only).then(|| PicksTool {
            on: filters.picks_only,
            label: picks_label.clone(),
            about: i18n.t(keys::PICK_ABOUT),
        });
        // « Add a filter » is offered only while a filter of this level is
        // still off: Free, the picks (when offered), or the source choice
        // (Advanced, several sources).
        let can_add = !filters.free_only
            || (picks.as_ref().is_some_and(|tool| !tool.on))
            || (sources.is_some() && filters.sources.is_empty());
        let widen_link = widest
            .filter(|widest| searching && counts.kept > 0 && widest.results > counts.kept)
            .map(|widest| without(&widest));
        let suggest = widest.filter(|_| searching).map(|widest| {
            i18n.t_with(
                keys::LIST_NO_MATCH_SUGGEST,
                &[("filter", &filter_name(widest.filter))],
            )
        });

        Self {
            inputs: Inputs::of(i18n, level, basis, open),
            context,
            sort: query.sort,
            sort_prefix: i18n.t(keys::LIST_SORT_LABEL),
            sort_value: sort_name(i18n, query.sort),
            sort_options: Sort::offered(context)
                .iter()
                .map(|sort| (*sort, sort_name(i18n, *sort)))
                .collect(),
            filters_label: i18n.t(keys::LIST_FILTERS_LABEL),
            active: filters.active_count() as u32,
            free: FreeRow {
                on: filters.free_only,
                label: free_label,
                note,
            },
            sources,
            picks,
            add: (searching && !chips.is_empty() && can_add)
                .then(|| i18n.t(keys::LIST_SEARCH_ADD_FILTER)),
            chips,
            widen_link,
            reset: i18n.t(keys::LIST_FILTERS_RESET),
            done: i18n.t(keys::LIST_FILTERS_DONE),
            no_match: NoMatch {
                title: i18n.t(if searching {
                    keys::LIST_NO_MATCH_SEARCH_TITLE
                } else {
                    keys::LIST_NO_MATCH_TITLE
                }),
                hint: if searching {
                    i18n.t(keys::LIST_NO_MATCH_SEARCH_HINT)
                } else {
                    String::new()
                },
                widen,
                suggest,
            },
            open,
        }
    }

    /// Whether the sort is not the list's default: its trigger takes the
    /// accent.
    fn sort_is_changed(&self) -> bool {
        self.sort != Sort::default_for(self.context)
    }
}

/// The sort menu's trigger, and its menu.
fn sort_tool<'a>(ctx: &Ctx<'a>, bar: &'a Bar, compact: bool) -> Element<'a, Message> {
    let theme = ctx.theme;
    let trigger = if compact {
        primitives::menu_trigger_compact(
            IconName::SortAscending,
            None,
            bar.sort_is_changed(),
            theme,
        )
    } else {
        primitives::menu_trigger(
            Some(&bar.sort_prefix),
            &bar.sort_value,
            None,
            bar.sort_is_changed(),
            theme,
        )
    };
    let items = bar
        .sort_options
        .iter()
        .map(|(sort, label)| {
            MenuItem::new(None, label.clone(), Message::Refine(Refine::Sort(*sort)))
                .checked(*sort == bar.sort)
        })
        .collect();
    if bar.open.sort {
        components::menu_button_opened(trigger, items, "store-sort-menu", theme)
    } else {
        components::menu_button(trigger, items, "store-sort-menu", theme)
    }
}

/// The Filters button and its window.
fn filters_tool<'a>(ctx: &Ctx<'a>, bar: &'a Bar, compact: bool) -> Element<'a, Message> {
    let theme = ctx.theme;
    let count = (bar.active > 0).then_some(bar.active);
    let active = bar.active > 0;
    let trigger = if compact {
        primitives::menu_trigger_compact(IconName::Funnel, count, active, theme)
    } else {
        primitives::menu_trigger_with_icon(
            IconName::Funnel,
            None,
            &bar.filters_label,
            count,
            active,
            theme,
        )
    };
    components::popover_panel(
        trigger,
        filters_panel(ctx, bar),
        bar.open.filters,
        Message::FiltersOpen,
        PanelOptions {
            align: PopoverAlign::End,
            width: 360.0,
        },
        theme,
    )
}

/// What the Filters window holds: the Source row (Advanced, with a choice),
/// « Libre uniquement » and the footer.
fn filters_panel<'a>(ctx: &Ctx<'a>, bar: &'a Bar) -> Element<'a, Message> {
    let theme = ctx.theme;
    let mut content = column![].spacing(theme.spacing().sm);
    if let Some(sources) = &bar.sources {
        let title = row![
            primitives::caption_secondary(&sources.title, theme),
            components::source_badge(&sources.tag, None, theme),
        ]
        .spacing(theme.spacing().xs)
        .align_y(iced::Alignment::Center);
        let options = sources
            .options
            .iter()
            .map(|(source, chosen, label)| {
                primitives::chip(
                    label,
                    *chosen,
                    Message::Refine(Refine::Source(*source, !*chosen)),
                    theme,
                )
            })
            .collect();
        content = content
            .push(title)
            .push(primitives::chip_group(options, theme))
            .push(primitives::divider(theme));
    }
    content
        .push(primitives::toggle(
            &bar.free.label,
            Some(&bar.free.note),
            bar.free.on,
            |on| Message::Refine(Refine::FreeOnly(on)),
            theme,
        ))
        .push(components::panel_footer(
            &bar.reset,
            (bar.active > 0).then_some(Message::Refine(Refine::ResetFilters)),
            &bar.done,
            Message::FiltersOpen(false),
            theme,
        ))
        .into()
}

/// The header's tools: Sort, then Filters; `compact` is the folded form
/// (an icon each) `list_header_folding` falls back to.
pub fn tools<'a>(ctx: &Ctx<'a>, bar: &'a Bar, compact: bool) -> Vec<Element<'a, Message>> {
    let mut tools = Vec::new();
    if let Some(picks) = &bar.picks {
        tools.push(picks_tool(ctx, picks));
    }
    tools.push(sort_tool(ctx, bar, compact));
    tools.push(filters_tool(ctx, bar, compact));
    tools
}

/// The « Choix de Hyprnux » switch: a pill, thumbs-up, on the toolbar's
/// left of the sort. It folds with the others: the same pill in both forms.
fn picks_tool<'a>(ctx: &Ctx<'a>, picks: &'a PicksTool) -> Element<'a, Message> {
    primitives::toggle_pill(
        IconName::ThumbsUp,
        &picks.label,
        picks.on,
        |on| Message::Refine(Refine::PicksOnly(on)),
        Some(&picks.about),
        ctx.theme,
    )
}

/// The line under the title: one chip per filter that is on, each
/// removable; on a search then « Ajouter un filtre » and the link that takes
/// the filter off that hides the most.
pub fn chips<'a>(ctx: &Ctx<'a>, bar: &'a Bar) -> Vec<Element<'a, Message>> {
    let theme = ctx.theme;
    let mut line: Vec<Element<'a, Message>> = bar
        .chips
        .iter()
        .map(|(change, label)| {
            primitives::removable_chip(label, Message::Refine(change.clone()), theme)
        })
        .collect();
    if let Some(label) = &bar.add {
        line.push(primitives::add_chip(
            label,
            Message::FiltersOpen(true),
            theme,
        ));
    }
    if let Some((change, label)) = &bar.widen_link {
        line.push(primitives::link_button(
            label.as_str(),
            Message::Refine(change.clone()),
            theme,
        ));
    }
    line
}

/// A list with apps but none that the filters keep (a category, or a
/// search): a title saying so, a hint where there is one, and one button per
/// filter that is on, with what taking it off gives.
pub fn no_match<'a>(ctx: &Ctx<'a>, bar: &Bar) -> Element<'a, Message> {
    let theme = ctx.theme;
    let buttons = row(bar.no_match.widen.iter().map(|(change, label)| {
        primitives::button_sized(
            label.clone(),
            ButtonVariant::Secondary,
            ButtonSize::Small,
            Message::Refine(change.clone()),
            theme,
        )
    }))
    .spacing(theme.spacing().sm)
    .width(Length::Shrink);
    components::empty_state(
        IconName::FunnelX,
        &bar.no_match.title,
        &bar.no_match.hint,
        Some(buttons.into()),
        theme,
    )
}

#[cfg(test)]
mod tests;
