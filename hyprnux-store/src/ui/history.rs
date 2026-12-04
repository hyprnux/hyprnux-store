//! Where the person is in the store, and the way back.
//!
//! A [`Route`] names a screen. [`History`] is the browser-like list of the
//! screens visited: Back and Forward move along it, a new destination cuts
//! off what was ahead, and it keeps at most [`MAX_ENTRIES`] entries (the
//! oldest go first). Each entry remembers what Back must restore: how far
//! the page was scrolled and which card was used to leave it.
//!
//! A search is one entry, however many letters are typed: the entry's query
//! is updated in place, so Back leaves the whole search at once.

use std::str::FromStr;

use crate::catalog::categories::Category;
use crate::catalog::listing::{Context, ListQuery};
use crate::catalog::search::DocId;
use crate::catalog::snapshot::ItemId;
use crate::ident::AppId;

/// The most entries kept.
pub const MAX_ENTRIES: usize = 100;

/// A screen of the store.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Route {
    Discover,
    Category(Category),
    /// What waits to be updated: the apps, then the system.
    Updates,
    /// The apps and tools on this computer.
    Installed,
    /// The system components, a sub-page of [`Installed`](Self::Installed).
    System,
    /// The results of the query the entry holds.
    Search,
    /// One app (or package) page.
    App(ItemId),
    /// What runs and what ended in this session: reached from the header's
    /// indicator, never from the sidebar (the `activity` variant may add an
    /// entry to it).
    Activity,
    /// The sources of apps on this computer, and the one to add: the
    /// sidebar's foot and the `sources` action (`ui/sources.rs`).
    Sources,
}

impl Route {
    /// The context of the list this screen sorts and filters: a search's own,
    /// and a category's for every other screen (they have no list).
    pub fn list_context(&self) -> Context {
        match self {
            Route::Search => Context::Search,
            _ => Context::Category,
        }
    }

    /// The entry of the sidebar this screen belongs to, if any: a category
    /// page to its own entry, the system components to Installed, an app page
    /// and a search to none.
    pub fn sidebar_entry(&self) -> Option<Route> {
        match self {
            Route::Discover => Some(Route::Discover),
            Route::Category(_) => Some(self.clone()),
            Route::Updates => Some(Route::Updates),
            Route::Installed | Route::System => Some(Route::Installed),
            // The entry the `sidebar` variant adds at the foot is the one
            // that lights; without it nothing does.
            Route::Activity => Some(Route::Activity),
            Route::Sources => Some(Route::Sources),
            Route::Search | Route::App(_) => None,
        }
    }
}

/// `--qa-page`'s value: a route and, for a search, its query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QaPage {
    pub route: Route,
    pub query: String,
}

/// Why a `--qa-page` value was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QaPageError(pub String);

impl FromStr for QaPage {
    type Err = QaPageError;

    /// `discover`, `category:<id>`, `updates`, `installed`, `system`,
    /// `activity`, `sources`, `search:<text>`, `app:<app id>`.
    fn from_str(text: &str) -> Result<Self, QaPageError> {
        let bad = || QaPageError(text.to_string());
        let page = |route| QaPage {
            route,
            query: String::new(),
        };
        let (word, argument) = match text.split_once(':') {
            Some((word, argument)) => (word, Some(argument)),
            None => (text, None),
        };
        match (word, argument) {
            ("discover", None) => Ok(page(Route::Discover)),
            ("updates", None) => Ok(page(Route::Updates)),
            ("installed", None) => Ok(page(Route::Installed)),
            ("system", None) => Ok(page(Route::System)),
            ("activity", None) => Ok(page(Route::Activity)),
            ("sources", None) => Ok(page(Route::Sources)),
            ("category", Some(id)) => Category::from_id(id)
                .map(|category| page(Route::Category(category)))
                .ok_or_else(bad),
            ("search", Some(query)) if !query.trim().is_empty() => Ok(QaPage {
                route: Route::Search,
                query: query.to_string(),
            }),
            ("app", Some(id)) => id
                .parse::<AppId>()
                .map(|id| page(Route::App(DocId::App(id))))
                .map_err(|_| bad()),
            _ => Err(bad()),
        }
    }
}

/// What Back restores about a screen it leaves.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub route: Route,
    /// The search text, for a [`Route::Search`] entry; empty otherwise.
    pub query: String,
    /// How far the page was scrolled when it was left.
    pub scroll_y: f32,
    /// The card used to leave it, to get its focus back.
    pub focus: Option<ItemId>,
    /// How many times « Afficher plus » was pressed on it: Back finds the
    /// list as long as it was left, so the scroll lands on the same card.
    pub more_steps: usize,
    /// The sort and filters of a category page or a search, as the person
    /// left them: Back and Forward find the list as it was (the entry wins
    /// over the session's). Unused by the other screens.
    pub list: ListQuery,
}

impl Entry {
    fn new(route: Route) -> Self {
        Self {
            query: String::new(),
            scroll_y: 0.0,
            focus: None,
            more_steps: 0,
            list: ListQuery::new(route.list_context()),
            route,
        }
    }
}

/// The visited screens and the one shown.
#[derive(Debug, Clone, PartialEq)]
pub struct History {
    entries: Vec<Entry>,
    /// The index of the shown entry.
    at: usize,
}

impl History {
    pub fn new(route: Route) -> Self {
        Self {
            entries: vec![Entry::new(route)],
            at: 0,
        }
    }

    /// A history that starts on a `--qa-page`.
    pub fn starting_at(page: &QaPage) -> Self {
        let mut history = Self::new(page.route.clone());
        history.entries[0].query = page.query.clone();
        history
    }

    pub fn current(&self) -> &Entry {
        &self.entries[self.at]
    }

    pub fn can_go_back(&self) -> bool {
        self.at > 0
    }

    pub fn can_go_forward(&self) -> bool {
        self.at + 1 < self.entries.len()
    }

    /// Remembers how far the shown page is scrolled, keeping its focus.
    pub fn remember_scroll(&mut self, scroll_y: f32) {
        self.entries[self.at].scroll_y = scroll_y;
    }

    /// Remembers what the shown page looks like before it is left.
    pub fn remember(&mut self, scroll_y: f32, focus: Option<ItemId>) {
        let entry = &mut self.entries[self.at];
        entry.scroll_y = scroll_y;
        entry.focus = focus;
    }

    /// « Afficher plus » was pressed on the page of `route`: its list grows
    /// by one step. A press for a page no longer shown changes nothing
    /// (`false`).
    pub fn show_more(&mut self, route: &Route) -> bool {
        let entry = &mut self.entries[self.at];
        if entry.route != *route {
            return false;
        }
        entry.more_steps += 1;
        true
    }

    /// The shown entry's sort and filters become `list`; its list is cut at
    /// the first step again, since what it holds changed.
    pub fn set_list(&mut self, list: ListQuery) {
        let entry = &mut self.entries[self.at];
        entry.list = list;
        entry.more_steps = 0;
    }

    /// Goes to `route`: a new entry, and what was ahead is forgotten.
    /// Going where the person already is changes nothing (`false`).
    pub fn push(&mut self, route: Route) -> bool {
        if self.current().route == route {
            return false;
        }
        self.entries.truncate(self.at + 1);
        self.entries.push(Entry::new(route));
        if self.entries.len() > MAX_ENTRIES {
            self.entries.remove(0);
        }
        self.at = self.entries.len() - 1;
        true
    }

    /// The search text became `query` (not blank). On a search entry it
    /// changes that entry in place; elsewhere it opens one. `true` when
    /// the screen changed.
    pub fn search(&mut self, query: &str) -> bool {
        let opened = self.current().route != Route::Search;
        if opened {
            self.push(Route::Search);
        }
        self.entries[self.at].query = query.to_string();
        opened
    }

    /// The search was cleared: its entry is dropped, as if it had never
    /// been, and the screen before it shows. Not on a search entry, nothing
    /// changes (`false`).
    pub fn end_search(&mut self) -> bool {
        if self.current().route != Route::Search {
            return false;
        }
        self.entries.remove(self.at);
        if self.entries.is_empty() {
            self.entries.push(Entry::new(Route::Discover));
        }
        self.at = self.at.saturating_sub(1);
        true
    }

    /// The entry one step back, without going there.
    pub fn peek_back(&self) -> Option<&Entry> {
        self.at.checked_sub(1).map(|at| &self.entries[at])
    }

    /// One step back; the entry reached, or `None` at the start.
    pub fn back(&mut self) -> Option<&Entry> {
        let at = self.at.checked_sub(1)?;
        self.at = at;
        Some(&self.entries[at])
    }

    /// One step forward; the entry reached, or `None` at the end.
    pub fn forward(&mut self) -> Option<&Entry> {
        if !self.can_go_forward() {
            return None;
        }
        self.at += 1;
        Some(&self.entries[self.at])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::listing::Sort;

    fn app(id: &str) -> Route {
        Route::App(DocId::App(id.parse().unwrap()))
    }

    #[test]
    fn the_history_never_keeps_more_than_its_bound_and_forgets_the_oldest() {
        let mut history = History::new(Route::Discover);
        for n in 0..(MAX_ENTRIES + 20) {
            history.push(app(&format!("org.example.app{n}")));
        }
        assert_eq!(history.entries.len(), MAX_ENTRIES);
        // The newest is shown, and the oldest still reachable is the 21st.
        assert_eq!(
            history.current().route,
            app(&format!("org.example.app{}", MAX_ENTRIES + 19))
        );
        let mut oldest = None;
        while let Some(entry) = history.back() {
            oldest = Some(entry.route.clone());
        }
        assert_eq!(oldest, Some(app("org.example.app20")));
    }

    #[test]
    fn a_search_is_one_entry_updated_in_place() {
        let mut history = History::new(Route::Discover);
        assert!(history.search("f"), "the first letter opens the entry");
        for query in ["fi", "fir", "fire"] {
            assert!(!history.search(query), "{query}: same entry");
        }
        assert_eq!(history.entries.len(), 2);
        assert_eq!(history.current().route, Route::Search);
        assert_eq!(history.current().query, "fire");
        // One Back leaves the whole search.
        assert_eq!(history.back().unwrap().route, Route::Discover);
        assert!(!history.can_go_back());
        // And Forward finds the search as it was left.
        assert_eq!(history.forward().unwrap().query, "fire");
    }

    #[test]
    fn an_entry_starts_with_the_default_sort_of_its_own_kind_of_list() {
        let mut history = History::new(Route::Discover);
        history.search("fire");
        assert_eq!(
            history.current().list.sort,
            Sort::default_for(Context::Search)
        );
        history.push(Route::Installed);
        assert_eq!(
            history.current().list.sort,
            Sort::default_for(Context::Category)
        );
        assert_ne!(
            Sort::default_for(Context::Search),
            Sort::default_for(Context::Category),
            "the two kinds differ, or this test proves nothing"
        );
    }

    #[test]
    fn clearing_the_search_drops_its_entry() {
        let mut history = History::new(Route::Installed);
        history.search("fire");
        assert!(history.end_search());
        assert_eq!(history.current().route, Route::Installed);
        assert!(!history.can_go_forward(), "an empty search is not a place");
        assert!(!history.end_search(), "nothing to end");
        // A search in the middle of the list: what follows it stays.
        let mut history = History::new(Route::Discover);
        history.search("a");
        history.push(app("org.example.one"));
        history.back();
        assert!(history.end_search());
        assert_eq!(history.current().route, Route::Discover);
        assert_eq!(history.forward().unwrap().route, app("org.example.one"));
    }

    #[test]
    fn back_and_forward_move_along_the_entries() {
        let mut history = History::new(Route::Discover);
        history.push(Route::Installed);
        history.push(Route::System);
        assert!(history.can_go_back() && !history.can_go_forward());
        assert_eq!(history.back().unwrap().route, Route::Installed);
        assert_eq!(history.back().unwrap().route, Route::Discover);
        assert!(history.back().is_none(), "at the start");
        assert_eq!(history.forward().unwrap().route, Route::Installed);
        // A new destination cuts off what was ahead.
        history.push(Route::Category(Category::Games));
        assert!(!history.can_go_forward());
        assert_eq!(history.back().unwrap().route, Route::Installed);
        assert!(history.forward().is_some());
        assert!(history.forward().is_none(), "at the end");
    }

    #[test]
    fn going_where_you_are_adds_nothing() {
        let mut history = History::new(Route::Discover);
        assert!(!history.push(Route::Discover));
        assert!(history.push(Route::Installed));
        assert!(!history.push(Route::Installed));
        assert_eq!(history.entries.len(), 2);
    }

    #[test]
    fn an_entry_gives_back_the_scroll_and_the_focus_it_was_left_with() {
        let mut history = History::new(Route::Installed);
        let card = DocId::App("org.example.one".parse().unwrap());
        history.remember(412.5, Some(card.clone()));
        history.push(Route::App(card.clone()));
        history.remember(7.0, None);
        let entry = history.back().unwrap();
        assert_eq!(entry.route, Route::Installed);
        assert_eq!(entry.scroll_y, 412.5);
        assert_eq!(entry.focus, Some(card));
        // The page ahead kept its own.
        assert_eq!(history.forward().unwrap().scroll_y, 7.0);
    }

    #[test]
    fn qa_pages_parse_every_route_and_refuse_the_rest() {
        let route = |text: &str| text.parse::<QaPage>().map(|page| page.route);
        assert_eq!(route("discover"), Ok(Route::Discover));
        assert!(
            route("categories").is_err(),
            "there is no such page any more"
        );
        assert_eq!(route("updates"), Ok(Route::Updates));
        assert_eq!(route("installed"), Ok(Route::Installed));
        assert_eq!(route("system"), Ok(Route::System));
        assert_eq!(
            route("category:games"),
            Ok(Route::Category(Category::Games))
        );
        assert_eq!(
            route("app:org.mozilla.firefox"),
            Ok(app("org.mozilla.firefox"))
        );
        let search: QaPage = "search:fire fox".parse().unwrap();
        assert_eq!(
            (search.route, search.query.as_str()),
            (Route::Search, "fire fox")
        );
        for category in Category::ALL {
            assert_eq!(
                route(&format!("category:{}", category.id())),
                Ok(Route::Category(category))
            );
        }
        for bad in [
            "",
            "home",
            "Installed",
            "search",
            "search:",
            "search:  ",
            "category",
            "category:nope",
            "app:",
            "app:not an id",
            "installed:1",
            "updates:1",
            "system:x",
        ] {
            assert_eq!(route(bad), Err(QaPageError(bad.to_string())), "{bad:?}");
        }
    }

    #[test]
    fn a_page_belongs_to_one_sidebar_entry() {
        assert_eq!(Route::System.sidebar_entry(), Some(Route::Installed));
        assert_eq!(Route::Updates.sidebar_entry(), Some(Route::Updates));
        assert_eq!(
            Route::Category(Category::Games).sidebar_entry(),
            Some(Route::Category(Category::Games))
        );
        assert_eq!(Route::Search.sidebar_entry(), None);
        assert_eq!(app("org.example.one").sidebar_entry(), None);
    }

    #[test]
    fn the_steps_of_a_list_belong_to_the_entry_and_a_stale_press_is_ignored() {
        let games = Route::Category(Category::Games);
        let mut history = History::new(Route::Discover);
        history.push(games.clone());
        assert!(history.show_more(&games));
        assert!(history.show_more(&games));
        assert_eq!(history.current().more_steps, 2);
        // A press for a page that is not the one shown changes nothing.
        assert!(!history.show_more(&Route::Installed));
        assert_eq!(history.current().more_steps, 2);
        // Leaving and coming back by Back or Forward keeps the count; a new
        // entry for the same route starts at none.
        history.push(Route::Installed);
        assert_eq!(history.current().more_steps, 0);
        assert_eq!(history.back().unwrap().more_steps, 2);
        history.push(Route::Discover);
        history.push(games);
        assert_eq!(history.current().more_steps, 0);
    }
}
