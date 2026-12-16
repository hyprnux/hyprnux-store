//! Where the person is and what the screen there shows: the history, the
//! search text and its results, the open or folded lists, and the scroll
//! to put back. Plain state with no widget in it, so each rule is tested on
//! its own; the app turns its answers into tasks (reading and restoring the
//! scroll, focusing a card).
//!
//! A move is made in two beats: the page being left is asked how far it is
//! scrolled, then [`Browsing::make_move`] gets that offset, because the
//! history keeps it with the entry it belongs to.
//!
//! A page a link opened ([`Move::Link`]) is a new visit with nothing
//! focused: whatever held the focus before, Enter on it presses nothing.

use super::history::{History, Route};
use super::level::Level;
use super::page::{Catalog, LIST_STEP};
use super::refine::{Basis, Refine, Shown};
use super::search::{self, Found};
use super::system;
use crate::catalog::listing::{Context, ListQuery};
use crate::catalog::snapshot::{ItemId, Snapshot};
use crate::ident::SourceId;

/// A way to change the screen.
#[derive(Debug, Clone, PartialEq)]
pub enum Move {
    /// To a screen; the card used to leave, if any.
    To(Route, Option<ItemId>),
    /// To the screen before the one shown.
    Back,
    /// To the screen after the one shown.
    Forward,
    /// To a parent screen: one step back when the history just came from
    /// it, else a new visit.
    BackTo(Route),
    /// The search text became this (not blank) while another screen shows.
    Search(String),
    /// This move, asked for by a link: once made, nothing is focused.
    Link(Box<Move>),
}

/// Where a page returns to once it is shown: how far it was scrolled and
/// the card to focus.
#[derive(Debug, Clone, PartialEq)]
pub struct Restore {
    pub scroll_y: f32,
    pub focus: Option<ItemId>,
    /// A link opened the page: whatever holds the focus loses it, and
    /// `focus` is `None`.
    pub blur: bool,
}

impl Restore {
    /// The top of a page, nothing to focus.
    fn top() -> Self {
        Self {
            scroll_y: 0.0,
            focus: None,
            blur: false,
        }
    }
}

/// What a change of the search text asks of the app.
#[derive(Debug, Clone, PartialEq)]
pub enum SearchStep {
    /// Done: the state changed (or there was nothing to change).
    Done,
    /// The search must open first: read the scroll of the page being left,
    /// then make this move.
    Open(Move),
}

#[derive(Debug, Clone)]
pub struct Browsing {
    history: History,
    /// The search field's text.
    search: String,
    found: Found,
    more_open: bool,
    restore: Option<Restore>,
    /// The card to focus once the list « Afficher plus » grew is drawn.
    after_more: Option<ItemId>,
    /// The sort and filters of the category pages, one for all of them and
    /// for the session only (never written anywhere): a category visited
    /// anew starts with them. A history entry keeps the ones it was left
    /// with, and Back and Forward bring those back instead.
    session: ListQuery,
    /// The same for the searches, apart from the categories': a search
    /// opened anew starts with these.
    search_session: ListQuery,
    /// What the category page shown lists under its entry's sort and
    /// filters.
    shown: Shown,
    /// The offer picked in « Une autre source », and the app it was picked
    /// on: another app starts at its own first offer.
    offer: Option<(ItemId, SourceId)>,
    /// The level searches run at: Advanced also finds the AUR's apps.
    level: Level,
    /// Whether installing from the AUR is on (`sources.aur.enabled`): Basic
    /// then finds the AUR's apps too.
    community_in_basic: bool,
}

impl Browsing {
    pub fn new(history: History) -> Self {
        let search = history.current().query.clone();
        Self {
            history,
            search,
            found: Found::default(),
            more_open: false,
            restore: None,
            after_more: None,
            session: ListQuery::new(Context::Category),
            search_session: ListQuery::new(Context::Search),
            shown: Shown::default(),
            offer: None,
            level: Level::Basic,
            community_in_basic: false,
        }
    }

    /// Searches run at `level` from the next refresh on.
    pub fn set_level(&mut self, level: Level) {
        self.level = level;
    }

    /// Basic searches find the AUR's apps (`on`) or not, from the next
    /// refresh on. Whether it changed.
    pub fn set_community_in_basic(&mut self, on: bool) -> bool {
        std::mem::replace(&mut self.community_in_basic, on) != on
    }

    /// « Une autre source » was used on the page of `on`: that app shows
    /// `source`'s offer. The app is the one the message names, the page that
    /// drew the choice, never the page shown now (a link may have changed
    /// it before the click is handled).
    pub fn pick_offer(&mut self, on: ItemId, source: SourceId) {
        self.offer = Some((on, source));
    }

    /// The offer picked for `id`'s page, if one was. A page opened by an
    /// alias is the page of the item it names: the choice is made on that
    /// item's id.
    pub fn offer_for(&self, id: &ItemId, catalog: Catalog<'_>) -> Option<SourceId> {
        let id = catalog
            .ready()
            .and_then(|snapshot| snapshot.item(id))
            .map_or(id, |item| &item.id);
        self.offer
            .as_ref()
            .filter(|(on, _)| on == id)
            .map(|(_, source)| *source)
    }

    /// Starts the session of the screen shown, and its entry, with `list`
    /// (`--qa-filters`).
    pub fn start_list(&mut self, list: ListQuery, catalog: Catalog<'_>) {
        *self.session_mut() = list.clone();
        self.history.set_list(list);
        self.refresh_found(catalog);
    }

    /// The sort and filters a visit anew to the kind of screen shown (a
    /// category, or a search) starts with.
    pub fn session(&self) -> &ListQuery {
        match self.history.current().route {
            Route::Search => &self.search_session,
            _ => &self.session,
        }
    }

    fn session_mut(&mut self) -> &mut ListQuery {
        match self.history.current().route {
            Route::Search => &mut self.search_session,
            _ => &mut self.session,
        }
    }

    /// What the sort and filter tools of the screen shown read: a search's
    /// or a category page's numbers.
    pub fn basis(&self) -> Basis<'_> {
        match self.route() {
            Route::Search => Basis {
                context: Context::Search,
                query: &self.history.current().list,
                counts: &self.found.counts,
                widen: &self.found.widen,
            },
            _ => self.shown.basis(),
        }
    }

    /// The category page shown: its query and what it lists.
    pub fn shown(&self) -> &Shown {
        &self.shown
    }

    /// The person changed the sort or the filters of the category page or
    /// the search shown. The entry keeps the result, so does the session of
    /// its kind, and the page starts again at its top: what it lists is
    /// another list.
    pub fn refine(&mut self, change: &Refine, catalog: Catalog<'_>) {
        if !matches!(self.route(), Route::Category(_) | Route::Search) {
            return;
        }
        let mut list = self.history.current().list.clone();
        change.apply(&mut list);
        if list == self.history.current().list {
            return;
        }
        *self.session_mut() = list.clone();
        self.history.set_list(list);
        self.after_more = None;
        self.refresh_found(catalog);
        self.restore = Some(Restore::top());
    }

    pub fn history(&self) -> &History {
        &self.history
    }

    pub fn route(&self) -> &Route {
        &self.history.current().route
    }

    /// The query of the search entry shown (empty on any other).
    pub fn query(&self) -> &str {
        &self.history.current().query
    }

    /// The text in the search field.
    pub fn search_text(&self) -> &str {
        &self.search
    }

    pub fn found(&self) -> &Found {
        &self.found
    }

    pub fn more_open(&self) -> bool {
        self.more_open
    }

    pub fn toggle_more(&mut self) {
        self.more_open = !self.more_open;
    }

    /// « Afficher plus » was pressed on the page of `route`. The count
    /// belongs to the history entry, so Back and Forward find the list as
    /// long as it was left, and a new visit starts at one step. The button
    /// goes with the press: the first card it revealed is kept to take the
    /// focus once drawn, so a keyboard user carries on there.
    pub fn show_more(&mut self, route: &Route, catalog: Catalog<'_>) {
        let shown = self.limit();
        if !self.history.show_more(route) {
            return;
        }
        self.after_more = match (route, catalog) {
            // The list the sort and filters give, not the whole category.
            (Route::Category(_), Catalog::Ready(snapshot)) => self
                .shown
                .listing
                .items
                .get(shown)
                .map(|at| snapshot.items[*at].id.clone()),
            (_, Catalog::Ready(snapshot)) => {
                Cut::of(route).and_then(|cut| first_beyond(cut, snapshot, shown))
            }
            (_, Catalog::Loading | Catalog::Unavailable) => None,
        };
    }

    /// The card to focus, once, when the grown list is drawn.
    pub fn take_after_more(&mut self) -> Option<ItemId> {
        self.after_more.take()
    }

    /// How many cards a list draws.
    pub fn limit(&self) -> usize {
        LIST_STEP * (1 + self.history.current().more_steps)
    }

    /// Whether a frame is wanted: a page to put back, or a card to focus.
    pub fn is_restoring(&self) -> bool {
        self.restore.is_some() || self.after_more.is_some()
    }

    /// The page to put back, once, when its first frame is there.
    pub fn take_restore(&mut self) -> Option<Restore> {
        self.restore.take()
    }

    /// Whether `movement` goes anywhere (Back at the start does not).
    pub fn can(&self, movement: &Move) -> bool {
        match movement {
            Move::Back => self.history.can_go_back(),
            Move::Forward => self.history.can_go_forward(),
            Move::To(..) | Move::BackTo(_) | Move::Search(_) => true,
            Move::Link(movement) => self.can(movement),
        }
    }

    /// The first result of the search shown: what Enter opens and Down
    /// reaches.
    pub fn first_result(&self, catalog: Catalog<'_>) -> Option<ItemId> {
        let Catalog::Ready(snapshot) = catalog else {
            return None;
        };
        if let Some(at) = self.found.first() {
            return Some(snapshot.items[at].id.clone());
        }
        let at = *self.found.community.first()?;
        Some(snapshot.community.as_ref()?.items[at].id.clone())
    }

    /// What the search shown finds, again: the query or the catalog changed.
    pub fn refresh_found(&mut self, catalog: Catalog<'_>) {
        self.found = match (self.route(), catalog) {
            (Route::Search, Catalog::Ready(snapshot)) => search::find_at(
                snapshot,
                self.query(),
                &self.history.current().list,
                self.level,
                self.community_in_basic,
            ),
            _ => Found::default(),
        };
        self.shown = match (self.route(), catalog.ready()) {
            (Route::Category(category), Some(snapshot)) => {
                Shown::of(snapshot, *category, &self.history.current().list)
            }
            _ => Shown::default(),
        };
    }

    /// Makes `movement`, the page it leaves being scrolled `scroll_y`.
    pub fn make_move(&mut self, movement: Move, scroll_y: f32, catalog: Catalog<'_>) {
        if let Move::Link(movement) = movement {
            self.make_move(*movement, scroll_y, catalog);
            self.blur_on_arrival();
            return;
        }
        // The page reached is put back where it was left; a new one starts
        // at the top.
        let reached = match movement {
            Move::To(route, focus) => {
                if *self.route() != route {
                    self.history.remember(scroll_y, focus);
                }
                self.enter(route);
                None
            }
            Move::Search(text) => {
                if *self.route() != Route::Search {
                    self.history.remember(scroll_y, None);
                }
                self.search_for(&text);
                None
            }
            Move::BackTo(route) => {
                self.history.remember_scroll(scroll_y);
                let came_from = self
                    .history
                    .peek_back()
                    .is_some_and(|entry| entry.route == route);
                if came_from {
                    self.history.back().cloned()
                } else {
                    self.enter(route);
                    None
                }
            }
            Move::Back => {
                self.history.remember_scroll(scroll_y);
                self.history.back().cloned()
            }
            Move::Forward => {
                self.history.remember_scroll(scroll_y);
                self.history.forward().cloned()
            }
            Move::Link(_) => unreachable!("made above"),
        };
        self.arrived(
            reached.map(|entry| Restore {
                scroll_y: entry.scroll_y,
                focus: entry.focus,
                blur: false,
            }),
            catalog,
        );
    }

    /// The page about to show was opened by a link: nothing on it gets the
    /// focus, and what held it loses it.
    fn blur_on_arrival(&mut self) {
        let restore = self.restore.get_or_insert_with(Restore::top);
        restore.focus = None;
        restore.blur = true;
    }

    /// A link asks for the search of `text`: shown in place when a search
    /// shows, else opened by a [`Move::Link`]. A blank text ends the search
    /// shown, if any. Either way nothing is focused on arrival; the app
    /// gives the empty field the focus when no page is about to show.
    pub fn search_link(&mut self, text: String, catalog: Catalog<'_>) -> SearchStep {
        let blank = text.trim().is_empty();
        let on_search = *self.route() == Route::Search;
        if blank && !on_search {
            return SearchStep::Done;
        }
        match self.search_changed(if blank { String::new() } else { text }, catalog) {
            SearchStep::Done => {
                self.blur_on_arrival();
                SearchStep::Done
            }
            SearchStep::Open(movement) => SearchStep::Open(Move::Link(Box::new(movement))),
        }
    }

    /// The search entry holds `text`: a search opened anew starts with the
    /// session's sort and filters, one already shown keeps its own.
    fn search_for(&mut self, text: &str) {
        if self.history.search(text) {
            self.history.set_list(self.search_session.clone());
        }
    }

    /// Goes to `route` as a new visit: a category starts with the session's
    /// sort and filters.
    fn enter(&mut self, route: Route) {
        let category = matches!(route, Route::Category(_));
        if self.history.push(route) && category {
            self.history.set_list(self.session.clone());
        }
    }

    /// A screen is shown: its search text, folded lists and scroll are put
    /// in order.
    fn arrived(&mut self, restore: Option<Restore>, catalog: Catalog<'_>) {
        self.search = self.query().to_string();
        self.more_open = false;
        self.after_more = None;
        self.refresh_found(catalog);
        self.restore = Some(restore.unwrap_or_else(Restore::top));
    }

    /// The search field's text changed to `text`.
    pub fn search_changed(&mut self, text: String, catalog: Catalog<'_>) -> SearchStep {
        let blank = text.trim().is_empty();
        let on_search = *self.route() == Route::Search;
        self.search = text.clone();
        match (blank, on_search) {
            // Nothing to search: the search entry goes, the screen before
            // it shows as it was left.
            (true, true) => {
                self.history.end_search();
                let entry = self.history.current();
                let restore = Restore {
                    scroll_y: entry.scroll_y,
                    focus: entry.focus.clone(),
                    blur: false,
                };
                self.arrived(Some(restore), catalog);
                SearchStep::Done
            }
            (true, false) => SearchStep::Done,
            (false, true) => {
                self.search_for(&text);
                self.more_open = false;
                self.refresh_found(catalog);
                self.restore = Some(Restore::top());
                SearchStep::Done
            }
            (false, false) => SearchStep::Open(Move::Search(text)),
        }
    }
}

/// The pages whose lists are cut at the limit, and whose first card past
/// it is read from the snapshot. A category's cut list is the sorted and
/// filtered one, `Browsing::shown`; the other pages have no cut list.
#[derive(Debug, Clone, Copy)]
enum Cut {
    Installed,
    System,
}

impl Cut {
    fn of(route: &Route) -> Option<Self> {
        match route {
            Route::Installed => Some(Self::Installed),
            Route::System => Some(Self::System),
            Route::Category(_)
            | Route::Discover
            | Route::Updates
            | Route::Search
            | Route::Activity
            | Route::Sources
            | Route::App(_) => None,
        }
    }
}

/// The first card of the `cut` page's list(s) past the first `shown`: what
/// « Afficher plus » revealed. Installed has two lists and the system
/// components five, each cut at the same limit; the first one that goes
/// past it is the list the button closed.
fn first_beyond(cut: Cut, snapshot: &Snapshot, shown: usize) -> Option<ItemId> {
    let at = match cut {
        Cut::Installed => {
            let installed = &snapshot.installed;
            installed
                .apps
                .get(shown)
                .or_else(|| installed.tools.get(shown))
        }
        Cut::System => system::groups(snapshot)
            .into_iter()
            .find_map(|(_, list)| list.get(shown)),
    }?;
    Some(snapshot.items[*at].id.clone())
}

#[cfg(test)]
mod tests;
