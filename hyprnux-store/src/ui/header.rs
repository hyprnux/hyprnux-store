//! The header of every screen: Back and Forward at the start, then the
//! screen's overline, title and count with its tools at the end
//! (`hyprnux-ui`'s `list_header`), and room kept free for the window
//! controls.
//!
//! The search field lives at the top of the sidebar; in the rail, which is
//! too narrow for it, it is the header's one tool. A screen with a header
//! of its own (an app page, the system components) has no heading here,
//! only the buttons. The free room drags the window.

use std::borrow::Cow;

use hyprnux_ui::components::{self, WindowControlsSide};
use hyprnux_ui::icons::IconName;
use hyprnux_ui::primitives::{
    self, icon_button, icon_button_disabled, search_field_with_keys, SearchFieldKey,
};
use hyprnux_ui::theme::HyprnuxTheme;
use iced::widget::{container, row, Space};
use iced::{Alignment, Element, Length};

use super::activity;
use super::format::{self, Day};
use super::history::{Entry, Route};
use super::page::{self, search_field_id, Catalog, Ctx};
use super::refine::{self, Bar, Shown};
use super::search::Found;
use crate::app::Message;
use crate::i18n::{keys, I18n};

/// The widest a title made of the user's search is shown, in characters:
/// the whole query is still what is searched.
const QUERY_SHOWN: usize = 60;

/// The search field's width as a header tool, in the rail.
const RAIL_FIELD_WIDTH: f32 = 260.0;

/// What a screen puts in the heading: a short line over the title, the
/// title, and how many things the screen lists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Heading {
    pub overline: Option<String>,
    pub title: String,
    pub count: Option<String>,
}

/// The heading of the screen at `route`, or `None` when it draws a header of
/// its own (an app page, the system components). Discover's overline is
/// `today`. A count is there only
/// while the catalog is, and only when it says something: « 0 résultat » is
/// the empty state's job. A category counts its apps, and its results once
/// a filter is on.
pub fn heading(
    route: &Route,
    query: &str,
    catalog: Catalog<'_>,
    found: &Found,
    shown: &Shown,
    today: Day,
    i18n: &I18n,
) -> Option<Heading> {
    let ready = catalog.ready();
    let counted = |key, count: usize| (count > 0).then(|| i18n.t_count(key, count as u64));
    let plain = |key| Heading {
        overline: None,
        title: i18n.t(key),
        count: None,
    };
    Some(match route {
        Route::Discover => Heading {
            overline: Some(format::day_overline(i18n, today)),
            ..plain(keys::NAV_DISCOVER)
        },
        Route::Category(category) => Heading {
            overline: Some(i18n.t(keys::CATEGORY_OVERLINE)),
            title: i18n.t(super::categories::label(*category)),
            count: ready.and_then(|snapshot| {
                if shown.query.filters.is_empty() {
                    counted(
                        keys::CATEGORY_COUNT,
                        super::categories::count(snapshot, *category),
                    )
                } else {
                    counted(keys::LIST_RESULTS, shown.listing.counts.kept)
                }
            }),
        },
        // The screen counts what waits in its own summary line.
        Route::Updates => plain(keys::NAV_UPDATES),
        Route::Installed => Heading {
            // The apps only: the tools are a section of their own.
            count: ready
                .and_then(|snapshot| counted(keys::INSTALLED_COUNT, snapshot.installed.apps.len())),
            ..plain(keys::NAV_INSTALLED)
        },
        Route::Search => Heading {
            overline: Some(i18n.t(keys::SEARCH_OVERLINE)),
            title: i18n.t_with(keys::SEARCH_TITLE, &[("query", &shown_query(query))]),
            // Everything the filters keep, before the lists are cut at their limit:
            // the number the Filters window will show.
            count: counted(keys::SEARCH_COUNT, found.counts.kept),
        },
        Route::Activity => plain(keys::ACTIVITY_TITLE),
        Route::Sources => plain(keys::NAV_SOURCES),
        Route::System | Route::App(_) => return None,
    })
}

/// What the app page's back link names: the screen it came from, as that
/// screen's own title (« Vidéo », « Recherche : fire », the other app's name).
pub fn back_label(entry: &Entry, catalog: Catalog<'_>, i18n: &I18n) -> String {
    match &entry.route {
        Route::Discover => i18n.t(keys::NAV_DISCOVER),
        Route::Category(category) => i18n.t(super::categories::label(*category)),
        Route::Updates => i18n.t(keys::NAV_UPDATES),
        Route::Installed => i18n.t(keys::NAV_INSTALLED),
        Route::System => i18n.t(keys::NAV_SYSTEM),
        Route::Activity => i18n.t(keys::ACTIVITY_TITLE),
        Route::Sources => i18n.t(keys::NAV_SOURCES),
        Route::Search => i18n.t_with(keys::SEARCH_TITLE, &[("query", &shown_query(&entry.query))]),
        Route::App(id) => catalog
            .ready()
            .and_then(|snapshot| snapshot.item(id))
            .map_or_else(|| i18n.t(keys::APP_UNAVAILABLE), |item| item.name.clone()),
    }
}

/// `query` as a title shows it: trimmed, and cut with « … » past
/// [`QUERY_SHOWN`] characters, never leaving a mark or a joiner dangling.
fn shown_query(query: &str) -> Cow<'_, str> {
    let query = query.trim();
    if query.chars().count() <= QUERY_SHOWN {
        return Cow::Borrowed(query);
    }
    let mut cut: String = query.chars().take(QUERY_SHOWN).collect();
    // A joiner or a variation selector at the end belongs to what follows.
    while cut.ends_with(['\u{200d}', '\u{fe0e}', '\u{fe0f}']) {
        cut.pop();
    }
    cut.push('…');
    Cow::Owned(cut)
}

/// What the header shows.
pub struct State<'a> {
    pub heading: Option<Heading>,
    /// The sort and filter tools, and the chips of the filters on: a
    /// category page's.
    pub refine: Option<&'a Bar>,
    pub search: String,
    /// On an app page, the screen the person came from, named next to the
    /// history buttons.
    pub back_label: Option<String>,
    /// Whether the search field is in the header (the rail) and not at the
    /// top of the sidebar.
    pub field_here: bool,
    pub can_back: bool,
    pub can_forward: bool,
    /// The Activity button after Back and Forward: there only while
    /// something runs, waits, or ended and was not seen.
    pub indicator: Option<activity::Indicator>,
}

/// The width the window controls take at the end of the row when they sit
/// in the right corner, so the tools never slide under them.
pub fn controls_reserve(theme: &HyprnuxTheme) -> f32 {
    let config = theme.chrome_config();
    if config.controls_shown() && config.placement() == WindowControlsSide::Right {
        let sizing = theme.sizing();
        4.0 * sizing.chrome_cell + 2.0 * sizing.chrome_edge
    } else {
        0.0
    }
}

/// The search field, wired to the store's search: what the sidebar and the
/// rail's header both draw (never both at once: the id is unique).
pub fn search_field<'a>(ctx: &Ctx<'a>, text: &str) -> Element<'a, Message> {
    let has_text = !text.is_empty();
    search_field_with_keys(
        &ctx.i18n.t(keys::TOOLBAR_SEARCH_PLACEHOLDER),
        text,
        Message::SearchChanged,
        Message::SearchCleared,
        search_field_id(),
        move |key| match key {
            // Escape with text clears it; with none the field lets go.
            SearchFieldKey::Escape if !has_text => None,
            SearchFieldKey::Up => None,
            key => Some(Message::SearchKey(key)),
        },
        ctx.theme,
    )
}

pub fn view<'a>(ctx: &Ctx<'a>, state: &State<'a>, on_drag: Message) -> Element<'a, Message> {
    let theme = ctx.theme;
    let step = |icon, enabled: bool, press: Message, label: crate::i18n::Key| {
        let button = if enabled {
            icon_button(icon, press, theme)
        } else {
            icon_button_disabled(icon, theme)
        };
        page::tip(button, ctx.i18n.t(label), theme)
    };
    let history = row![
        step(
            IconName::CaretLeft,
            state.can_back,
            Message::Back,
            keys::TOOLBAR_BACK
        ),
        step(
            IconName::CaretRight,
            state.can_forward,
            Message::Forward,
            keys::TOOLBAR_FORWARD
        ),
    ]
    .spacing(theme.spacing().xxs);
    let history = match &state.indicator {
        Some(indicator) => history.push(activity::indicator_view(indicator, ctx.sweep, theme)),
        None => history,
    };

    let field = || -> Element<'a, Message> {
        container(search_field(ctx, &state.search))
            .width(Length::Fixed(RAIL_FIELD_WIDTH))
            .into()
    };
    let content: Element<'a, Message> = match &state.heading {
        Some(heading) => {
            let mut tools = state
                .refine
                .map(|bar| refine::tools(ctx, bar, false))
                .unwrap_or_default();
            let mut compact = state
                .refine
                .map(|bar| refine::tools(ctx, bar, true))
                .unwrap_or_default();
            if state.field_here {
                tools.push(field());
                compact.push(field());
            }
            let chips = state
                .refine
                .map(|bar| refine::chips(ctx, bar))
                .unwrap_or_default();
            let list = components::list_header_folding(
                heading.overline.as_deref(),
                &heading.title,
                heading.count.clone(),
                tools,
                compact,
                chips,
                theme,
            );
            row![history, list]
                .spacing(theme.spacing().md)
                .align_y(Alignment::Center)
                .into()
        }
        None => {
            let mut line = row![history]
                .spacing(theme.spacing().md)
                .align_y(Alignment::Center);
            if let Some(label) = state.back_label.as_deref() {
                line = line.push(primitives::body_secondary(label, theme));
            }
            line = line.push(Space::new().width(Length::Fill));
            if state.field_here {
                line = line.push(field());
            }
            line.into()
        }
    };
    let gutter = theme.sizing().gutter;
    let header = container(content)
        .padding(iced::Padding {
            top: theme.spacing().md,
            right: gutter + controls_reserve(ctx.theme),
            bottom: theme.spacing().sm,
            left: gutter,
        })
        .width(Length::Fill);
    components::drag_region(header, on_drag, theme)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::history::History;

    #[test]
    fn the_back_label_names_the_screen_the_person_came_from() {
        let i18n = I18n::builtin_for("en");
        let snapshot = crate::ui::test_fire_snapshot(1);
        let ready = Catalog::Ready(&snapshot);
        let entry = |route, query: &str| {
            let mut entry = History::new(route).current().clone();
            entry.query = query.to_string();
            entry
        };
        assert_eq!(
            back_label(&entry(Route::Discover, ""), ready, &i18n),
            "Discover"
        );
        assert_eq!(
            back_label(
                &entry(
                    Route::Category(crate::catalog::categories::Category::Games),
                    ""
                ),
                ready,
                &i18n
            ),
            i18n.t(super::super::categories::label(
                crate::catalog::categories::Category::Games
            ))
        );
        assert_eq!(
            back_label(&entry(Route::Search, "fire"), ready, &i18n),
            i18n.t_with(keys::SEARCH_TITLE, &[("query", "fire")])
        );
    }

    #[test]
    fn a_short_query_is_shown_whole_and_trimmed() {
        assert_eq!(shown_query("  fire  "), "fire");
        let odd = "e\u{301} \u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}";
        assert_eq!(shown_query(odd), odd);
    }

    #[test]
    fn a_long_query_is_cut_with_an_ellipsis_and_keeps_no_dangling_joiner() {
        let long = "a".repeat(QUERY_SHOWN + 30);
        let shown = shown_query(&long);
        assert_eq!(shown.chars().count(), QUERY_SHOWN + 1);
        assert!(shown.ends_with('…'));
        // A joiner right at the cut is dropped with it.
        let joined = format!("{}\u{200D}rest", "b".repeat(QUERY_SHOWN - 1));
        let shown = shown_query(&joined);
        assert!(shown.ends_with("b…"), "{shown}");
    }
}
