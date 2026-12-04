//! The sidebar (or the rail, when the desktop asks for one), top to bottom:
//! the search field (the sidebar only: the rail's is in the header),
//! Découvrir, Mises à jour (with how many lines wait there, nothing at
//! none) and Installées, then the section Catégories, its ten entries each
//! with its icon on a tile of its own colour and how many apps it holds.
//! At the foot: Activity (the `activity` variant's `sidebar` only), then
//! Sources, unless the `sources` variant is `installed` ([`foot`]).
//!
//! The `sidebar` variant picks how the categories look.

use hyprnux_ui::components::{self, NavStyle, RecessStyle};
use hyprnux_ui::icons::IconName;
use hyprnux_ui::primitives::NavBadge;
use iced::{Color, Element};

use super::categories;
use super::header;
use super::history::Route;
use super::page::{Catalog, Ctx};
use crate::app::Message;
use crate::catalog::categories::Category;
use crate::i18n::{keys, Key};

/// How the category entries look (the `sidebar` variant).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Layout {
    /// The icon on a tile of the category's colour, the number quiet at
    /// the end of the line.
    #[default]
    Tinted,
    /// The same tiles and no number: the counts are in the page header.
    Quiet,
    /// No tile: the plain icon and the number in an accent pill.
    Plain,
}

impl Layout {
    /// The variant's values, first is the default.
    #[cfg(debug_assertions)]
    pub const VARIANTS: &'static [&'static str] = &["tinted", "quiet", "plain"];

    pub fn from_variant(value: Option<&str>) -> Self {
        match value {
            Some("quiet") => Self::Quiet,
            Some("plain") => Self::Plain,
            _ => Self::Tinted,
        }
    }
}

/// One entry: its icon, its label and where it goes.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub icon: IconName,
    pub label: Key,
    pub route: Route,
    /// Set on a category: the colour of its tile.
    pub tint: Option<Color>,
}

/// What the list holds, in order.
#[derive(Debug, Clone, PartialEq)]
pub enum Row {
    Entry(Entry),
    /// The label of the section that follows.
    Section(Key),
}

/// The sidebar's rows, top to bottom.
pub fn rows() -> Vec<Row> {
    let mut rows = vec![
        Row::Entry(Entry {
            icon: IconName::Compass,
            label: keys::NAV_DISCOVER,
            route: Route::Discover,
            tint: None,
        }),
        Row::Entry(Entry {
            icon: IconName::ArrowsClockwise,
            label: keys::NAV_UPDATES,
            route: Route::Updates,
            tint: None,
        }),
        Row::Entry(Entry {
            icon: IconName::HardDrives,
            label: keys::NAV_INSTALLED,
            route: Route::Installed,
            tint: None,
        }),
        Row::Section(keys::NAV_CATEGORIES),
    ];
    rows.extend(Category::ALL.into_iter().map(|category| {
        Row::Entry(Entry {
            icon: categories::icon(category),
            label: categories::label(category),
            route: Route::Category(category),
            tint: Some(categories::tint(category)),
        })
    }));
    rows
}

/// The entries at the sidebar's foot, top to bottom: Activity when
/// `activity` (the `activity` variant's `sidebar`), then Sources unless
/// the `sources` variant moved it to Installed.
pub fn foot(activity: bool, sources: bool) -> Vec<Entry> {
    let activity = activity.then_some(Entry {
        icon: IconName::ListChecks,
        label: keys::ACTIVITY_TITLE,
        route: Route::Activity,
        tint: None,
    });
    let sources_entry = Entry {
        icon: IconName::Stack,
        label: keys::NAV_SOURCES,
        route: Route::Sources,
        tint: None,
    };
    activity
        .into_iter()
        .chain(sources.then_some(sources_entry))
        .collect()
}

/// Whether `entry` is the one lit while `current` is shown.
fn is_active(entry: &Route, current: &Route) -> bool {
    current.sidebar_entry().as_ref() == Some(entry)
}

/// What the sidebar or rail shows.
pub struct Nav<'a, 's> {
    pub current: &'s Route,
    pub style: NavStyle,
    pub layout: Layout,
    pub catalog: Catalog<'a>,
    /// How many lines wait on the Updates screen
    /// ([`Pending::badge`](super::updates::Pending::badge)); `None` at none.
    pub updates: Option<u32>,
    /// The text in the search field.
    pub search: &'s str,
    pub background: Option<RecessStyle>,
    /// On the sidebar's brand row.
    pub title: &'s str,
    /// The entry at the foot that leads to Activity (the `activity`
    /// variant's `sidebar`); the other values have none.
    pub activity: bool,
    /// The entry at the foot that leads to Sources (the `sources`
    /// variant's default); `installed` has none.
    pub sources: bool,
}

/// The number `entry` shows: how many apps a category holds, once the
/// catalog is there, or how many lines wait for an update (none when none
/// does).
fn count_of(entry: &Entry, nav: &Nav<'_, '_>) -> Option<u32> {
    match &entry.route {
        Route::Category(category) => nav
            .catalog
            .ready()
            .map(|snapshot| categories::count(snapshot, *category) as u32),
        Route::Updates => nav.updates,
        _ => None,
    }
}

/// The sidebar or rail.
pub fn view<'a>(ctx: &Ctx<'a>, nav: &Nav<'a, '_>, on_drag: Message) -> Element<'a, Message> {
    let theme = ctx.theme;
    let item = |entry: &Entry| -> Element<'a, Message> {
        let label = ctx.i18n.t(entry.label);
        let active = is_active(&entry.route, nav.current);
        let press = Message::Navigate(entry.route.clone(), None);
        let count = count_of(entry, nav);
        match (nav.style, entry.tint, nav.layout) {
            (NavStyle::Sidebar, Some(tint), Layout::Tinted | Layout::Quiet) => {
                let count = count.filter(|_| nav.layout == Layout::Tinted);
                components::nav_item_tinted(entry.icon, tint, &label, count, active, press, theme)
            }
            (NavStyle::Rail, Some(tint), Layout::Tinted | Layout::Quiet) => {
                components::nav_item_rail_tinted(entry.icon, tint, &label, active, press, theme)
            }
            (NavStyle::Sidebar, _, _) => components::nav_item_with_badge(
                entry.icon,
                &label,
                active,
                count.map(NavBadge::Count),
                press,
                theme,
            ),
            (NavStyle::Rail, _, _) => components::nav_item_rail_with_badge(
                entry.icon,
                &label,
                active,
                count.map(NavBadge::Count),
                press,
                theme,
            ),
        }
    };
    let items: Vec<Element<'a, Message>> = rows()
        .iter()
        .filter_map(|row| match row {
            Row::Entry(entry) => Some(item(entry)),
            // The rail has no room for a label.
            Row::Section(label) => (nav.style == NavStyle::Sidebar)
                .then(|| components::nav_section(&ctx.i18n.t(*label), theme)),
        })
        .collect();
    let foot: Vec<Element<'a, Message>> =
        foot(nav.activity, nav.sources).iter().map(item).collect();
    match nav.style {
        NavStyle::Sidebar => components::sidebar_draggable_with_header(
            nav.title,
            Some(IconName::Storefront),
            header::search_field(ctx, nav.search),
            items,
            foot,
            nav.background,
            on_drag,
            theme,
        ),
        NavStyle::Rail => components::sidebar_rail(
            IconName::Storefront,
            items,
            foot,
            nav.background,
            on_drag,
            theme,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_variant_defaults_to_the_tinted_entries() {
        assert_eq!(Layout::from_variant(None), Layout::Tinted);
        assert_eq!(Layout::from_variant(Some("tinted")), Layout::Tinted);
        assert_eq!(Layout::from_variant(Some("quiet")), Layout::Quiet);
        assert_eq!(Layout::from_variant(Some("plain")), Layout::Plain);
        #[cfg(debug_assertions)]
        assert_eq!(Layout::VARIANTS[0], "tinted");
    }

    #[test]
    fn the_entry_lit_is_the_one_the_page_belongs_to() {
        let lit = |current: Route| -> Vec<Route> {
            rows()
                .iter()
                .filter_map(|row| match row {
                    Row::Entry(entry) if is_active(&entry.route, &current) => {
                        Some(entry.route.clone())
                    }
                    _ => None,
                })
                .collect()
        };
        assert_eq!(lit(Route::Discover), [Route::Discover]);
        assert_eq!(
            lit(Route::Category(Category::Games)),
            [Route::Category(Category::Games)]
        );
        assert_eq!(lit(Route::Updates), [Route::Updates]);
        assert_eq!(lit(Route::System), [Route::Installed]);
        assert!(lit(Route::Search).is_empty());
        assert_eq!(Route::Sources.sidebar_entry(), Some(Route::Sources));
    }

    #[test]
    fn the_foot_always_leads_to_the_sources() {
        let routes = |activity| -> Vec<Route> {
            foot(activity, true)
                .into_iter()
                .map(|entry| entry.route)
                .collect()
        };
        assert_eq!(routes(false), [Route::Sources]);
        assert_eq!(routes(true), [Route::Activity, Route::Sources]);
        assert!(foot(false, false).is_empty(), "the `installed` placement");
        let sources = foot(false, true).remove(0);
        assert!(is_active(&sources.route, &Route::Sources));
        assert!(!is_active(&sources.route, &Route::Installed));
    }

    #[test]
    fn every_entry_and_the_section_are_translated() {
        for tag in ["fr", "en"] {
            let i18n = crate::i18n::I18n::builtin_for(tag);
            for row in rows() {
                let key = match row {
                    Row::Entry(entry) => entry.label,
                    Row::Section(label) => label,
                };
                assert!(!i18n.t(key).starts_with("store."), "{tag}");
            }
            for entry in foot(true, true) {
                assert!(!i18n.t(entry.label).starts_with("store."), "{tag}");
            }
        }
    }
}
