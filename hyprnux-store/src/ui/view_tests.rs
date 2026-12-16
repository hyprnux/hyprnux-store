//! The screens looked into as a person sees them: each view is built over
//! fixture catalogs and read with a headless iced simulator (no window, no
//! GPU, no real system data).

use hyprnux_ui::components::NavStyle;
use hyprnux_ui::theme::HyprnuxTheme;
use iced::advanced::clipboard::Null;
use iced::advanced::widget::operation::focusable::focus;
use iced::keyboard::key::Named;
use iced::Element;
use iced_test::core::renderer::Headless;
use iced_test::runtime::user_interface::{Cache, UserInterface};
use iced_test::Simulator;

use super::cards::{Mark, Pill};
use super::categories::{Cards, PageLook};
use super::format::Day;
use super::history::Route;
use super::icons::Icons;
use super::level::Level;
use super::page::{Catalog, Ctx, LIST_STEP};
use super::refine::{Bar, Open, Shown};
use super::search::{self, Found};
use super::{categories, discover, header, installed, nav};
use super::{test_category_snapshot, test_fire_snapshot, test_snapshot_of};
use crate::app::Message;
use crate::catalog::categories::Category;
use crate::catalog::listing::{Context, ListQuery, Sort};
use crate::catalog::snapshot::Snapshot;
use crate::i18n::{keys, I18n, Key};
use crate::test_support::Scratch;

/// No Flatpak list read: what the Updates screen shows of Flatpak while the
/// system's list is unknown, for the tests that are not about it.
static NO_FLATPAK: super::updates::FlatpakLists = super::updates::FlatpakLists {
    mine: super::updates::FlatpakListed::None,
    everyone: super::updates::FlatpakListed::None,
};

/// What a screen needs to be drawn in one language: the theme, the strings
/// and an icon service over an empty folder.
struct Bench {
    _scratch: Scratch,
    theme: HyprnuxTheme,
    i18n: I18n,
    icons: Icons,
    actions: crate::actions::ActionsState,
}

impl Bench {
    fn new(tag: &str) -> Self {
        let scratch = Scratch::new("view-tests");
        let icons = Icons::sandboxed(scratch.path());
        Self {
            _scratch: scratch,
            theme: HyprnuxTheme::new(false),
            i18n: I18n::builtin_for(tag),
            icons,
            actions: crate::actions::ActionsState::default(),
        }
    }

    /// The drawing context of the screen at `route`, listing `limit` cards.
    fn ctx<'a>(&'a self, route: &'a Route, limit: usize) -> Ctx<'a> {
        Ctx {
            theme: &self.theme,
            i18n: &self.i18n,
            icons: &self.icons,
            shots: crate::ui::shots::ShotImages::none(),
            route,
            phase: 0.0,
            limit,
            mark: Mark::default(),
            can_install: true,
            can_remove: true,
            can_update: true,
            updates: &crate::ui::updates::Listed::Reading,
            aur_install: crate::ui::page::AurInstall::Off,
            include_apps: true,
            aur_pick: None,
            aur_preferred: crate::catalog::community::VariantKind::Binary,
            source_order: crate::ui::page::default_source_order(),
            aur_catalogue: crate::aur::check::Shown::Quiet,
            actions: &self.actions,
            sweep: 0.0,
        }
    }

    fn t(&self, key: Key) -> String {
        self.i18n.t(key)
    }

    fn category_name(&self, category: Category) -> String {
        self.t(categories::label(category))
    }
}

/// What a category page lists under a sort and filters, and the strings of
/// its tools: what the app keeps for the page (`StoreApp`'s `bar`).
struct Listed {
    shown: Shown,
    bar: Bar,
    cards: Cards,
    level: Level,
}

impl Listed {
    /// The defaults: A–Z, no filter, feature cards, Basic.
    fn new(bench: &Bench, snapshot: &Snapshot, category: Category) -> Self {
        Self::with(
            bench,
            snapshot,
            category,
            ListQuery::new(Context::Category),
            Level::Basic,
        )
    }

    fn with(
        bench: &Bench,
        snapshot: &Snapshot,
        category: Category,
        query: ListQuery,
        level: Level,
    ) -> Self {
        let shown = Shown::of(snapshot, category, &query);
        let bar = Bar::new(&bench.i18n, level, shown.basis(), Open::default());
        Self {
            shown,
            bar,
            cards: Cards::default(),
            level,
        }
    }

    /// The same, with the tools' windows open as `open` says.
    fn opened(mut self, bench: &Bench, open: Open) -> Self {
        self.bar = Bar::new(&bench.i18n, self.level, self.shown.basis(), open);
        self
    }

    fn look(&self) -> PageLook<'_> {
        PageLook {
            pill: Pill::Page,
            cards: self.cards,
            level: self.level,
            shown: &self.shown,
            bar: &self.bar,
        }
    }
}

/// Whether `text` is somewhere in the screen.
fn shows(ui: &mut Simulator<'_, Message>, text: &str) -> bool {
    ui.find(text).is_ok()
}

/// Whether a group header reading `text` is in the screen: the header
/// component sets its label in capitals.
fn shows_header(ui: &mut Simulator<'_, Message>, text: &str) -> bool {
    shows(ui, &text.to_uppercase())
}

/// The screens these tests look at.
#[derive(Clone, Copy)]
enum Screen {
    Discover,
    /// A category page; no app is in it over the snapshots these tests use
    /// for the alert.
    Category,
    /// A search that found nothing: no card, so no icon is asked for.
    NothingFound,
}

/// Whether the « Les détails des apps manquent » alert is in `screen`, in
/// language `tag`, over `snapshot`.
fn shows_the_alert(tag: &str, snapshot: &Snapshot, screen: Screen) -> bool {
    let bench = Bench::new(tag);
    let route = Route::Discover;
    let ctx = bench.ctx(&route, LIST_STEP);
    let catalog = Catalog::Ready(snapshot);
    let listed = Listed::new(&bench, snapshot, Category::Internet);
    let view: Element<'_, Message> = match screen {
        Screen::Discover => discover::view(&ctx, catalog, discover::Layout::Hero, Pill::Page),
        Screen::Category => categories::page(&ctx, catalog, Category::Internet, listed.look()),
        Screen::NothingFound => search::view(
            &ctx,
            catalog,
            "zzzz",
            &Found::default(),
            false,
            search::PageLook {
                layout: search::Layout::Rows,
                pill: Pill::Page,
                level: Level::Basic,
                bar: &listed.bar,
            },
        ),
    };
    let mut ui = iced_test::simulator(view);
    shows(&mut ui, &bench.t(keys::CATALOG_DETAILS_MISSING))
}

/// Packages with an AppStream folder that exists and is empty (the state of
/// a store whose `archlinux-appstream-data` is not installed).
fn without_details() -> Snapshot {
    let rows: Vec<(String, bool)> = ["fire-one", "firewall-stack"]
        .iter()
        .map(|name| (name.to_string(), false))
        .collect();
    test_snapshot_of("", &rows)
}

#[test]
fn the_alert_is_on_every_browsing_screen_only_when_the_details_are_missing() {
    let missing = without_details();
    let with = test_fire_snapshot(2);
    assert!(!missing.has_app_details() && with.has_app_details());
    for tag in ["fr", "en"] {
        for screen in [Screen::Discover, Screen::Category, Screen::NothingFound] {
            assert!(shows_the_alert(tag, &missing, screen), "{tag}: missing");
            assert!(!shows_the_alert(tag, &with, screen), "{tag}: present");
        }
    }
}

/// Network apps, some games and one music app, the first 14 installed:
/// Discover's fixture.
const ALL_LAYOUTS: [discover::Layout; 3] = [
    discover::Layout::Hero,
    discover::Layout::Magazine,
    discover::Layout::Mosaic,
];

/// The frozen day of the headings: a Saturday.
fn saturday() -> Day {
    Day::new(2026, 10, 3).expect("a real day")
}

fn home_fixture() -> Snapshot {
    test_category_snapshot(&[("Network", 14), ("Game", 2), ("Audio", 1)], 14)
}

/// The text of a message's `Navigate` target, if it is one.
fn navigated(ui: Simulator<'_, Message>) -> Vec<(Route, bool)> {
    ui.into_messages()
        .filter_map(|message| match message {
            Message::Navigate(route, focus) => Some((route, focus.is_some())),
            _ => None,
        })
        .collect()
}

#[test]
fn a_catalog_being_built_shows_the_preparing_line_on_every_browsing_screen() {
    for tag in ["fr", "en"] {
        let bench = Bench::new(tag);
        let line = bench.t(keys::CATALOG_PREPARING);
        let route = Route::Discover;
        let ctx = bench.ctx(&route, LIST_STEP);
        for layout in ALL_LAYOUTS {
            let mut ui =
                iced_test::simulator(discover::view(&ctx, Catalog::Loading, layout, Pill::Page));
            assert!(shows(&mut ui, &line), "{tag}: Discover {layout:?}");
        }
        let listed = Listed::new(&bench, &home_fixture(), Category::Games);
        let mut ui = iced_test::simulator(categories::page(
            &ctx,
            Catalog::Loading,
            Category::Games,
            listed.look(),
        ));
        assert!(shows(&mut ui, &line), "{tag}: a category");
        // When no catalog will come, the line would promise too much.
        let mut ui = iced_test::simulator(discover::view(
            &ctx,
            Catalog::Unavailable,
            discover::Layout::Hero,
            Pill::Page,
        ));
        assert!(!shows(&mut ui, &line), "{tag}: unavailable");
        assert!(shows(&mut ui, &bench.t(keys::CATALOG_UNAVAILABLE_TITLE)));
    }
}

#[test]
fn a_rebuild_keeps_the_screens_of_the_last_snapshot_and_only_the_first_build_prepares() {
    use crate::app::CatalogState;
    use std::sync::Arc;

    let snapshot = Arc::new(home_fixture());
    let mut state = CatalogState::Ready(Arc::clone(&snapshot));
    // A new backend restarts the builder while the store is open.
    state.start_building();
    for tag in ["fr", "en"] {
        let bench = Bench::new(tag);
        let line = bench.t(keys::CATALOG_PREPARING);
        let route = Route::Discover;
        let ctx = bench.ctx(&route, LIST_STEP);
        let mut ui = iced_test::simulator(discover::view(
            &ctx,
            state.view(),
            discover::Layout::Hero,
            Pill::Page,
        ));
        assert!(!shows(&mut ui, &line), "{tag}: Discover rebuilding");
        assert!(shows(&mut ui, "14 apps"), "{tag}: the counts stay");

        // The very first build still prepares.
        let mut first = CatalogState::Waiting;
        first.start_building();
        let mut ui = iced_test::simulator(discover::view(
            &ctx,
            first.view(),
            discover::Layout::Hero,
            Pill::Page,
        ));
        assert!(shows(&mut ui, &line), "{tag}: first build");
    }
}

/// A category page over `apps` network apps, `limit` listed, in English:
/// whether `text` is on it.
fn category_page_shows(apps: usize, limit: usize, texts: &[&str]) -> Vec<bool> {
    let snapshot = test_category_snapshot(&[("Network", apps)], 0);
    let bench = Bench::new("en");
    let route = Route::Category(Category::Internet);
    let ctx = bench.ctx(&route, limit);
    let listed = Listed::new(&bench, &snapshot, Category::Internet);
    let mut ui = iced_test::simulator(categories::page(
        &ctx,
        Catalog::Ready(&snapshot),
        Category::Internet,
        listed.look(),
    ));
    texts.iter().map(|text| shows(&mut ui, text)).collect()
}

#[test]
fn a_category_lists_two_hundred_apps_then_offers_more_only_past_that() {
    let more = "Show more";
    // Exactly one page: every app, no button.
    assert_eq!(
        category_page_shows(200, LIST_STEP, &["Network 000", "Network 199", more]),
        [true, true, false]
    );
    // One over: the 201st waits behind the button.
    assert_eq!(
        category_page_shows(201, LIST_STEP, &["Network 199", "Network 200", more]),
        [true, false, true]
    );
    // After a press the limit is 400: the 201st is there, the button gone.
    assert_eq!(
        category_page_shows(201, 2 * LIST_STEP, &["Network 200", more]),
        [true, false]
    );
    // And at the second boundary the button is back for the next step.
    assert_eq!(
        category_page_shows(400, 2 * LIST_STEP, &["Network 399", more]),
        [true, false]
    );
    assert_eq!(
        category_page_shows(401, 2 * LIST_STEP, &["Network 399", "Network 400", more]),
        [true, false, true]
    );
}

#[test]
fn show_more_names_the_screen_it_was_pressed_on() {
    let snapshot = test_category_snapshot(&[("Network", 3)], 0);
    let bench = Bench::new("en");
    let route = Route::Category(Category::Internet);
    // A limit of two leaves one app out, so the button is on screen.
    let ctx = bench.ctx(&route, 2);
    let listed = Listed::new(&bench, &snapshot, Category::Internet);
    let mut ui = iced_test::simulator(categories::page(
        &ctx,
        Catalog::Ready(&snapshot),
        Category::Internet,
        listed.look(),
    ));
    ui.click("Show more").unwrap();
    let pressed: Vec<Route> = ui
        .into_messages()
        .filter_map(|message| match message {
            Message::ShowMore(route) => Some(route),
            _ => None,
        })
        .collect();
    assert_eq!(pressed, [Route::Category(Category::Internet)]);
}

#[test]
fn a_category_with_no_app_says_so_in_both_languages() {
    let snapshot = home_fixture();
    for tag in ["fr", "en"] {
        let bench = Bench::new(tag);
        let route = Route::Category(Category::Office);
        let ctx = bench.ctx(&route, LIST_STEP);
        let listed = Listed::new(&bench, &snapshot, Category::Office);
        let mut ui = iced_test::simulator(categories::page(
            &ctx,
            Catalog::Ready(&snapshot),
            Category::Office,
            listed.look(),
        ));
        assert!(shows(&mut ui, &bench.t(keys::CATEGORY_EMPTY)), "{tag}");
        assert!(!shows(&mut ui, &bench.t(keys::LIST_SHOW_MORE)), "{tag}");
    }
}

/// Every Tab stop of a screen, in Tab order: its id (when it has one),
/// its bounds and whether it holds the focus.
#[derive(Default)]
struct Stops(Vec<(Option<iced::widget::Id>, iced::Rectangle, bool)>);

impl iced::advanced::widget::Operation for Stops {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn iced::advanced::widget::Operation)) {
        operate(self);
    }

    fn focusable(
        &mut self,
        id: Option<&iced::widget::Id>,
        bounds: iced::Rectangle,
        state: &mut dyn iced::advanced::widget::operation::Focusable,
    ) {
        self.0.push((id.cloned(), bounds, state.is_focused()));
    }
}

/// Gives the focus to the Tab stop number `index` (from 0), the way a Tab
/// press does, and takes it from the others.
struct FocusStop {
    index: usize,
    seen: usize,
}

impl iced::advanced::widget::Operation for FocusStop {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn iced::advanced::widget::Operation)) {
        operate(self);
    }

    fn focusable(
        &mut self,
        _id: Option<&iced::widget::Id>,
        _bounds: iced::Rectangle,
        state: &mut dyn iced::advanced::widget::operation::Focusable,
    ) {
        if self.seen == self.index {
            state.focus();
        } else {
            state.unfocus();
        }
        self.seen += 1;
    }
}

/// A built screen, for the tests that send it keys and operations.
type Built<'a> = UserInterface<'a, Message, iced::Theme, iced::Renderer>;

/// The Tab stops of `screen`, in Tab order.
fn stops(
    screen: &mut Built<'_>,
    renderer: &iced::Renderer,
) -> Vec<(Option<iced::widget::Id>, iced::Rectangle, bool)> {
    let mut probe = Stops::default();
    screen.operate(renderer, &mut probe);
    probe.0
}

/// The bounds of the focused Tab stop, if any.
fn focused_bounds(screen: &mut Built<'_>, renderer: &iced::Renderer) -> Option<iced::Rectangle> {
    stops(screen, renderer)
        .into_iter()
        .find_map(|(_, bounds, focused)| focused.then_some(bounds))
}

/// A headless renderer, as these keyboard tests build their screens.
fn headless() -> iced::Renderer {
    iced_test::futures::futures::executor::block_on(<iced::Renderer as Headless>::new(
        iced::Font::DEFAULT,
        iced::Pixels(14.0),
        None,
    ))
    .expect("a headless renderer")
}

/// Presses and releases `named` on `screen`.
fn tap(screen: &mut Built<'_>, renderer: &mut iced::Renderer, named: Named) {
    let events: Vec<_> = iced_test::simulator::tap_key(named, None).collect();
    screen.update(
        &events,
        iced::mouse::Cursor::Unavailable,
        renderer,
        &mut Null,
        &mut Vec::new(),
    );
}

/// The left edge of `text` on the screen.
fn left_of(ui: &mut Simulator<'_, Message>, text: &str) -> f32 {
    ui.find(text)
        .unwrap_or_else(|_| panic!("{text:?} is on the screen"))
        .bounds()
        .x
}

/// Discover in `layout` over `snapshot`, in a window tall enough to show
/// every card, as a simulator.
fn discover_ui<'a>(
    bench: &'a Bench,
    route: &'a Route,
    snapshot: &'a Snapshot,
    layout: discover::Layout,
) -> Simulator<'a, Message> {
    let ctx = bench.ctx(route, LIST_STEP);
    Simulator::with_size(
        iced::Settings::default(),
        iced::Size::new(1100.0, 2400.0),
        discover::view(&ctx, Catalog::Ready(snapshot), layout, Pill::Page),
    )
}

/// Where `text` is on the screen, as a reading order: its row, then its
/// column.
fn reading_place(ui: &mut Simulator<'_, Message>, text: &str) -> (i32, i32) {
    let bounds = ui
        .find(text)
        .unwrap_or_else(|_| panic!("{text:?} is on the screen"))
        .bounds();
    (bounds.y.round() as i32, bounds.x.round() as i32)
}

#[test]
fn discover_shows_the_ten_categories_in_order_with_their_counts_in_every_layout() {
    let snapshot = home_fixture();
    let route = Route::Discover;
    for tag in ["fr", "en"] {
        let bench = Bench::new(tag);
        for layout in ALL_LAYOUTS {
            let mut ui = discover_ui(&bench, &route, &snapshot, layout);
            let places: Vec<(i32, i32)> = Category::ALL
                .iter()
                .map(|category| reading_place(&mut ui, &bench.category_name(*category)))
                .collect();
            let mut sorted = places.clone();
            sorted.sort();
            assert_eq!(places, sorted, "{tag} {layout:?}: the category order");
            let mut distinct = places.clone();
            distinct.dedup();
            assert_eq!(distinct.len(), 10, "{tag} {layout:?}: ten places");
            for want in ["14 apps", "2 apps", "1 app"] {
                assert!(shows(&mut ui, want), "{tag} {layout:?}: {want}");
            }
            assert!(!shows(&mut ui, &bench.t(keys::CATALOG_PREPARING)), "{tag}");
        }
    }
}

#[test]
fn a_press_on_a_category_opens_its_page_in_every_layout() {
    let snapshot = home_fixture();
    let route = Route::Discover;
    for tag in ["fr", "en"] {
        let bench = Bench::new(tag);
        for layout in ALL_LAYOUTS {
            for category in [Category::Internet, Category::Games, Category::Utilities] {
                let mut ui = discover_ui(&bench, &route, &snapshot, layout);
                ui.click(bench.category_name(category).as_str()).unwrap();
                assert_eq!(
                    navigated(ui),
                    [(Route::Category(category), false)],
                    "{tag} {layout:?}"
                );
            }
        }
    }
}

#[test]
fn discover_has_no_editorial_shelf_no_choice_toggle_no_popularity_and_no_recent_apps() {
    // Fourteen apps installed: the recent ones have a place, and it is not here.
    let snapshot = home_fixture();
    let route = Route::Discover;
    for tag in ["fr", "en"] {
        let bench = Bench::new(tag);
        for layout in ALL_LAYOUTS {
            let mut ui = discover_ui(&bench, &route, &snapshot, layout);
            for absent in [
                "Choix de Hyprnux",
                "Hyprnux picks",
                "Hyprnux’s picks",
                "Pour bien démarrer",
                "Nouveau chez Hyprnux",
                "Les plus utilisés",
                "Most used",
                "Populaires",
                "Popular",
                "À la une",
                "Essentiels",
                "Installées récemment",
                "Recently installed",
                "Tout voir",
                "See all",
                "Parcourir par catégorie",
                "Browse by category",
                "Notre sélection",
                "Our selection",
                "Network 013",
            ] {
                assert!(!shows(&mut ui, absent), "{tag} {layout:?}: {absent:?}");
                assert!(
                    !shows(&mut ui, &absent.to_uppercase()),
                    "{tag} {layout:?}: {absent:?}"
                );
            }
        }
    }
}

#[test]
fn discover_is_the_ten_categories_and_nothing_to_press_but_them() {
    let snapshot = home_fixture();
    let route = Route::Discover;
    let bench = Bench::new("en");
    let ctx = bench.ctx(&route, LIST_STEP);
    let mut renderer = headless();
    for layout in ALL_LAYOUTS {
        let mut screen = UserInterface::build(
            discover::view(&ctx, Catalog::Ready(&snapshot), layout, Pill::Page),
            iced::Size::new(1100.0, 2400.0),
            Cache::default(),
            &mut renderer,
        );
        let stops = stops(&mut screen, &renderer);
        assert_eq!(stops.len(), 10, "{layout:?}: a Tab stop per category");
        // Tab order is reading order.
        let places: Vec<(i32, i32)> = stops
            .iter()
            .map(|(_, bounds, _)| (bounds.y.round() as i32, bounds.x.round() as i32))
            .collect();
        let mut sorted = places.clone();
        sorted.sort();
        assert_eq!(places, sorted, "{layout:?}: Tab order");
    }
}

/// Moves the focus with `named` from the first Tab stop and gives where it
/// lands.
fn arrow_from_first(layout: discover::Layout, named: Named) -> (iced::Rectangle, iced::Rectangle) {
    let snapshot = home_fixture();
    let route = Route::Discover;
    let bench = Bench::new("en");
    let ctx = bench.ctx(&route, LIST_STEP);
    let mut renderer = headless();
    let mut screen = UserInterface::build(
        discover::view(&ctx, Catalog::Ready(&snapshot), layout, Pill::Page),
        iced::Size::new(1100.0, 2400.0),
        Cache::default(),
        &mut renderer,
    );
    // Tab: the first stop takes the focus.
    screen.operate(&renderer, &mut FocusStop { index: 0, seen: 0 });
    let first = focused_bounds(&mut screen, &renderer).expect("Tab focuses the first stop");
    tap(&mut screen, &mut renderer, named);
    let moved = focused_bounds(&mut screen, &renderer).expect("the focus stays on a stop");
    (first, moved)
}

#[test]
fn the_arrow_keys_walk_the_poster_grid_in_every_layout() {
    for layout in ALL_LAYOUTS {
        let (first, right) = arrow_from_first(layout, Named::ArrowRight);
        assert!(
            right.x > first.x && (right.y - first.y).abs() < 1.0,
            "{layout:?}: Right goes to the next in the row"
        );
        let (first, down) = arrow_from_first(layout, Named::ArrowDown);
        assert!(
            down.y > first.y && (down.x - first.x).abs() < 1.0,
            "{layout:?}: Down goes to the next row"
        );
        let (first, left) = arrow_from_first(layout, Named::ArrowLeft);
        assert_eq!(left, first, "{layout:?}: Left at the start stays");
    }
}

#[test]
fn the_posters_take_one_to_four_to_a_row_by_width_in_every_layout() {
    let snapshot = home_fixture();
    let route = Route::Discover;
    let bench = Bench::new("en");
    let ctx = bench.ctx(&route, LIST_STEP);
    let per_row = |layout, width: f32| {
        let mut renderer = headless();
        let mut screen = UserInterface::build(
            discover::view(&ctx, Catalog::Ready(&snapshot), layout, Pill::Page),
            iced::Size::new(width, 2400.0),
            Cache::default(),
            &mut renderer,
        );
        let places = stops(&mut screen, &renderer);
        let first_row = places[0].1.y;
        places
            .iter()
            .filter(|(_, bounds, _)| (bounds.y - first_row).abs() < 1.0)
            .count()
    };
    // Three posters need 864 px, four 1156 px, two 572 px (12 px apart).
    // Without editorial data every layout is the posters alone.
    for layout in ALL_LAYOUTS {
        assert_eq!(per_row(layout, 500.0), 1, "{layout:?}");
        assert_eq!(per_row(layout, 640.0), 2, "{layout:?}");
        assert_eq!(per_row(layout, 1100.0), 3, "{layout:?}");
        assert_eq!(per_row(layout, 1155.0), 3, "{layout:?}");
        assert_eq!(per_row(layout, 1156.0), 4, "{layout:?}");
        assert_eq!(per_row(layout, 1500.0), 4, "{layout:?}");
    }
}

#[test]
fn discover_without_app_details_shows_the_alert_and_every_category() {
    let snapshot = without_details();
    let route = Route::Discover;
    for layout in ALL_LAYOUTS {
        let bench = Bench::new("en");
        let mut ui = discover_ui(&bench, &route, &snapshot, layout);
        assert!(shows(&mut ui, &bench.t(keys::CATALOG_DETAILS_MISSING)));
        for category in Category::ALL {
            assert!(shows(&mut ui, &bench.category_name(category)), "{layout:?}");
        }
    }
}

#[test]
fn the_discover_header_is_the_date_over_the_title() {
    let snapshot = home_fixture();
    for (tag, overline, title) in [
        ("fr", "samedi 3 octobre", "Découvrir"),
        ("en", "Saturday, October 3", "Discover"),
    ] {
        let heading = heading_of(tag, &Route::Discover, "", &snapshot, &Found::default()).unwrap();
        assert_eq!(heading.overline.as_deref(), Some(overline), "{tag}");
        assert_eq!(heading.title, title, "{tag}");
        assert_eq!(heading.count, None, "{tag}");
        let bench = Bench::new(tag);
        let route = Route::Discover;
        let ctx = bench.ctx(&route, LIST_STEP);
        let state = header::State {
            heading: Some(heading),
            refine: None,
            search: String::new(),
            back_label: None,
            field_here: false,
            can_back: false,
            can_forward: false,
            indicator: None,
        };
        let mut ui = Simulator::with_size(
            iced::Settings::default(),
            iced::Size::new(1100.0, 200.0),
            header::view(&ctx, &state, Message::Back),
        );
        // The overline is a plain text, in capitals; the title is inside
        // the header line, which a text search does not reach.
        assert!(shows(&mut ui, &overline.to_uppercase()), "{tag}");
    }
}

/// Installed over `snapshot`, in a window tall enough to show every row,
/// « Installées récemment » as `recent` says, unfolded or not.
fn installed_ui_with<'a>(
    bench: &'a Bench,
    route: &'a Route,
    snapshot: &'a Snapshot,
    recent: installed::Recent,
    unfolded: bool,
) -> Simulator<'a, Message> {
    let ctx = bench.ctx(route, LIST_STEP);
    Simulator::with_size(
        iced::Settings::default(),
        iced::Size::new(1100.0, 4000.0),
        installed::view(
            &ctx,
            Catalog::Ready(snapshot),
            Pill::Page,
            recent,
            unfolded,
            Level::Basic,
            None,
        ),
    )
}

/// Installed by default: the three apps installed last, folded.
fn installed_ui<'a>(
    bench: &'a Bench,
    route: &'a Route,
    snapshot: &'a Snapshot,
) -> Simulator<'a, Message> {
    installed_ui_with(bench, route, snapshot, installed::Recent::Few, false)
}

#[test]
fn installed_starts_with_the_three_apps_installed_last_then_the_list() {
    let snapshot = home_fixture();
    assert_eq!(snapshot.recent.len(), 12, "14 installed, 12 kept");
    let route = Route::Installed;
    for tag in ["fr", "en"] {
        let bench = Bench::new(tag);
        let mut ui = installed_ui(&bench, &route, &snapshot);
        let top = |ui: &mut Simulator<'_, Message>, text: &str| ui.find(text).unwrap().bounds().y;
        let recent = top(&mut ui, &bench.t(keys::INSTALLED_RECENT).to_uppercase());
        let apps = top(&mut ui, &bench.t(keys::INSTALLED_APPS).to_uppercase());
        assert!(recent < apps, "{tag}: the recent apps are the top section");
        // Newest first, three side by side.
        for name in ["Network 013", "Network 012", "Network 011"] {
            assert!(top(&mut ui, name) > recent, "{tag}: {name}");
            assert!(top(&mut ui, name) < apps, "{tag}: {name} is a recent one");
        }
        assert_eq!(
            top(&mut ui, "Network 013"),
            top(&mut ui, "Network 011"),
            "{tag}"
        );
        assert!(
            left_of(&mut ui, "Network 013") < left_of(&mut ui, "Network 012"),
            "{tag}: newest first"
        );
        // The fourth waits behind « Voir plus »: its only place is its row.
        assert!(top(&mut ui, "Network 010") > apps, "{tag}");
        let more = top(&mut ui, &bench.t(keys::INSTALLED_RECENT_MORE));
        assert!(
            more > recent && more < apps,
            "{tag}: « Voir plus » under them"
        );
        assert!(
            !shows(&mut ui, &bench.t(keys::INSTALLED_RECENT_LESS)),
            "{tag}"
        );
        // The list is still all there.
        assert!(shows(&mut ui, "Network 000"), "{tag}");
    }
}

#[test]
fn see_more_unfolds_the_twelve_apps_installed_last_and_see_less_folds_them() {
    let snapshot = home_fixture();
    let route = Route::Installed;
    for tag in ["fr", "en"] {
        let bench = Bench::new(tag);
        let mut ui = installed_ui(&bench, &route, &snapshot);
        ui.click(bench.t(keys::INSTALLED_RECENT_MORE).as_str())
            .unwrap();
        let pressed: Vec<Message> = ui.into_messages().collect();
        assert!(
            matches!(pressed.as_slice(), [Message::ToggleMoreResults]),
            "{tag}: {pressed:?}"
        );

        let mut ui = installed_ui_with(&bench, &route, &snapshot, installed::Recent::Few, true);
        let top = |ui: &mut Simulator<'_, Message>, text: &str| ui.find(text).unwrap().bounds().y;
        let apps = top(&mut ui, &bench.t(keys::INSTALLED_APPS).to_uppercase());
        // The twelfth newest is up there now; the thirteenth never is.
        assert!(top(&mut ui, "Network 002") < apps, "{tag}");
        assert!(top(&mut ui, "Network 001") > apps, "{tag}");
        assert!(
            shows(&mut ui, &bench.t(keys::INSTALLED_RECENT_LESS)),
            "{tag}"
        );
        assert!(
            !shows(&mut ui, &bench.t(keys::INSTALLED_RECENT_MORE)),
            "{tag}"
        );
    }
}

#[test]
fn the_last_variant_shows_the_newest_app_alone() {
    let snapshot = home_fixture();
    let route = Route::Installed;
    let bench = Bench::new("fr");
    let mut ui = installed_ui_with(&bench, &route, &snapshot, installed::Recent::Last, false);
    let top = |ui: &mut Simulator<'_, Message>, text: &str| ui.find(text).unwrap().bounds().y;
    let apps = top(&mut ui, &bench.t(keys::INSTALLED_APPS).to_uppercase());
    assert!(top(&mut ui, "Network 013") < apps);
    assert!(
        top(&mut ui, "Network 012") > apps,
        "the second newest waits"
    );
    assert!(shows(&mut ui, "Voir plus"));
}

#[test]
fn a_few_apps_installed_need_no_see_more() {
    let snapshot = test_category_snapshot(&[("Network", 3)], 3);
    let route = Route::Installed;
    for tag in ["fr", "en"] {
        let bench = Bench::new(tag);
        let mut ui = installed_ui(&bench, &route, &snapshot);
        assert!(
            !shows(&mut ui, &bench.t(keys::INSTALLED_RECENT_MORE)),
            "{tag}"
        );
        assert!(
            !shows(&mut ui, &bench.t(keys::INSTALLED_RECENT_LESS)),
            "{tag}"
        );
    }
}

#[test]
fn installed_has_no_recent_strip_when_nothing_is_installed() {
    let snapshot = test_category_snapshot(&[("Network", 3)], 0);
    let route = Route::Installed;
    for tag in ["fr", "en"] {
        let bench = Bench::new(tag);
        let mut ui = installed_ui(&bench, &route, &snapshot);
        assert!(
            !shows_header(&mut ui, &bench.t(keys::INSTALLED_RECENT)),
            "{tag}"
        );
        assert!(
            shows(&mut ui, &bench.t(keys::INSTALLED_EMPTY_TITLE)),
            "{tag}"
        );
    }
}

#[test]
fn left_and_right_walk_the_recent_apps_and_each_app_has_one_anchor_on_the_page() {
    let snapshot = test_category_snapshot(&[("Network", 3)], 3);
    let bench = Bench::new("en");
    let route = Route::Installed;
    // The walk of the apps alone: « Mettre à jour le système » would be
    // the page's first stop.
    let ctx = Ctx {
        can_update: false,
        aur_install: crate::ui::page::AurInstall::Off,
        aur_pick: None,
        aur_preferred: crate::catalog::community::VariantKind::Binary,
        aur_catalogue: crate::aur::check::Shown::Quiet,
        ..bench.ctx(&route, LIST_STEP)
    };
    let mut renderer = headless();
    let mut screen = UserInterface::build(
        installed::view(
            &ctx,
            Catalog::Ready(&snapshot),
            Pill::Page,
            installed::Recent::Few,
            false,
            Level::Basic,
            None,
        ),
        iced::Size::new(1100.0, 4000.0),
        Cache::default(),
        &mut renderer,
    );
    // An app's id is its row's: the recent card has none, so Back finds
    // one widget and the ids stay unique.
    let all = stops(&mut screen, &renderer);
    let ids: Vec<_> = all.iter().filter_map(|(id, _, _)| id.clone()).collect();
    for item in snapshot.items.iter().filter(|item| !item.kind.is_system()) {
        let id = super::page::item_id(&item.id);
        assert_eq!(
            ids.iter().filter(|seen| **seen == id).count(),
            1,
            "{}",
            item.name
        );
    }
    assert_eq!(all.len(), 3 + 3, "three recent cards, three rows");

    screen.operate(&renderer, &mut FocusStop { index: 0, seen: 0 });
    let first = focused_bounds(&mut screen, &renderer).expect("Tab focuses the recent apps");
    tap(&mut screen, &mut renderer, Named::ArrowRight);
    let second = focused_bounds(&mut screen, &renderer).unwrap();
    assert!(second.x > first.x && (second.y - first.y).abs() < 1.0);
    tap(&mut screen, &mut renderer, Named::ArrowRight);
    let third = focused_bounds(&mut screen, &renderer).unwrap();
    assert!(third.x > second.x && (third.y - second.y).abs() < 1.0);
    tap(&mut screen, &mut renderer, Named::ArrowLeft);
    assert_eq!(focused_bounds(&mut screen, &renderer), Some(second));
}

#[test]
fn a_category_with_no_app_has_no_number_on_its_tile() {
    let snapshot = home_fixture();
    for tag in ["fr", "en"] {
        let bench = Bench::new(tag);
        let zero = bench.i18n.t_count(keys::CATEGORY_COUNT, 0);
        let route = Route::Discover;
        let ctx = bench.ctx(&route, LIST_STEP);
        for layout in ALL_LAYOUTS {
            let mut ui = iced_test::simulator(discover::view(
                &ctx,
                Catalog::Ready(&snapshot),
                layout,
                Pill::Page,
            ));
            assert!(shows(&mut ui, "14 apps"), "{tag}: the others keep theirs");
            assert!(
                !shows(&mut ui, &zero),
                "{tag}: {zero:?} on Discover {layout:?}"
            );
        }
    }
}

/// Twenty `Graphics` apps, the first two installed, with every shelf of the
/// showcase marked: two featured (the first installed), the picks, the
/// popular and the new ones, and one collection.
fn showcase_fixture() -> Snapshot {
    use crate::catalog::editorial::CollectionMarks;
    use crate::catalog::Localized;
    let mut snapshot = test_category_snapshot(&[("Graphics", 20)], 2);
    let at = |snapshot: &Snapshot, n: usize| {
        let name = format!("Graphics {n:03}");
        snapshot
            .items
            .iter()
            .position(|item| item.name == name)
            .unwrap()
    };
    let n: Vec<usize> = (0..20).map(|n| at(&snapshot, n)).collect();
    let words = |en: &str, fr: &str| {
        let mut words = Localized::new();
        words.set(Some("en".parse().unwrap()), en.to_string());
        words.set(Some("fr".parse().unwrap()), fr.to_string());
        words
    };
    let marks = &mut snapshot.editorial;
    marks.featured = vec![n[0], n[2]];
    marks.taglines.insert(
        n[2],
        words("Draw like on paper", "Dessinez comme sur papier"),
    );
    marks.picks = vec![n[3], n[4], n[5]];
    marks.popular = vec![n[1], n[6], n[7], n[8]];
    marks.new = vec![(n[9], 3), (n[10], 2), (n[11], 1)];
    marks.collections = vec![CollectionMarks {
        id: "to-draw".to_string(),
        title: words("To draw and paint", "Pour dessiner et peindre"),
        items: vec![n[12], n[13], n[14]],
    }];
    snapshot
}

#[test]
fn discover_shows_the_editorial_showcase_without_the_installed_apps_in_every_layout() {
    let route = Route::Discover;
    for (tag, tagline, collection) in [
        (
            "fr",
            "Dessinez comme sur papier",
            "Pour dessiner et peindre",
        ),
        ("en", "Draw like on paper", "To draw and paint"),
    ] {
        // The catalog is built in the window's language.
        let mut snapshot = showcase_fixture();
        snapshot.lang = tag.parse().unwrap();
        let bench = Bench::new(tag);
        for layout in ALL_LAYOUTS {
            let mut ui = discover_ui(&bench, &route, &snapshot, layout);
            assert!(shows(&mut ui, tagline), "{tag} {layout:?}: the headline");
            assert!(shows(&mut ui, collection), "{tag} {layout:?}");
            for n in 2..15 {
                let name = format!("Graphics {n:03}");
                assert!(shows(&mut ui, &name), "{tag} {layout:?}: {name}");
            }
            for installed in ["Graphics 000", "Graphics 001"] {
                assert!(!shows(&mut ui, installed), "{tag} {layout:?}: {installed}");
            }
            for unmarked in ["Graphics 015", "Graphics 019"] {
                assert!(!shows(&mut ui, unmarked), "{tag} {layout:?}: {unmarked}");
            }
            assert!(
                shows(&mut ui, &bench.t(keys::DISCOVER_CATEGORIES)),
                "{tag} {layout:?}: the categories follow"
            );
            for category in Category::ALL {
                assert!(
                    shows(&mut ui, &bench.category_name(category)),
                    "{tag} {layout:?}"
                );
            }
        }
    }
}

/// An empty showcase says why, over the categories, in every layout: lists
/// missing is the sentence and a button to the updates page; another cause
/// is its own sentence, with nothing to press; no gap, or a showcase with
/// apps to show, says nothing. Fails if Discover drops the sentence or its
/// button.
#[test]
fn discover_says_why_its_showcase_is_empty_and_offers_the_update() {
    use crate::catalog::editorial::ShowcaseGap;

    let route = Route::Discover;
    for tag in ["fr", "en"] {
        let bench = Bench::new(tag);
        let missing = bench.t(keys::DISCOVER_EMPTY_LISTS_MISSING);
        let update = bench.t(keys::DISCOVER_EMPTY_UPDATE);
        let unavailable = bench.t(keys::DISCOVER_EMPTY_NO_SELECTION);
        for layout in ALL_LAYOUTS {
            let mut lists_missing = home_fixture();
            lists_missing.showcase_gap = Some(ShowcaseGap::ListsMissing);
            let mut ui = discover_ui(&bench, &route, &lists_missing, layout);
            assert!(shows(&mut ui, &missing), "{tag} {layout:?}");
            assert!(!shows(&mut ui, &unavailable), "{tag} {layout:?}");
            ui.click(update.as_str()).unwrap();
            assert_eq!(navigated(ui), [(Route::Updates, false)], "{tag} {layout:?}");

            let mut no_selection = home_fixture();
            no_selection.showcase_gap = Some(ShowcaseGap::NoSelection);
            let mut ui = discover_ui(&bench, &route, &no_selection, layout);
            assert!(shows(&mut ui, &unavailable), "{tag} {layout:?}");
            for absent in [&missing, &update] {
                assert!(!shows(&mut ui, absent), "{tag} {layout:?}: {absent}");
            }

            let mut shown = showcase_fixture();
            shown.lang = tag.parse().unwrap();
            shown.showcase_gap = Some(ShowcaseGap::ListsMissing);
            for snapshot in [home_fixture(), shown] {
                let mut ui = discover_ui(&bench, &route, &snapshot, layout);
                for absent in [&missing, &update, &unavailable] {
                    assert!(!shows(&mut ui, absent), "{tag} {layout:?}: {absent}");
                }
            }
        }
    }
}

#[test]
fn discover_names_the_hero_shelves() {
    let snapshot = showcase_fixture();
    let route = Route::Discover;
    for tag in ["fr", "en"] {
        let bench = Bench::new(tag);
        let mut ui = discover_ui(&bench, &route, &snapshot, discover::Layout::Hero);
        for key in [
            keys::DISCOVER_PICKS,
            keys::DISCOVER_POPULAR,
            keys::DISCOVER_NEW,
        ] {
            assert!(shows(&mut ui, &bench.t(key)), "{tag}: {key:?}");
        }
        let featured = bench.t(keys::DISCOVER_FEATURED).to_uppercase();
        assert!(shows(&mut ui, &featured), "{tag}");
    }
}

#[test]
fn a_press_on_a_showcase_app_opens_its_page_in_every_layout() {
    let snapshot = showcase_fixture();
    let route = Route::Discover;
    let bench = Bench::new("en");
    for layout in ALL_LAYOUTS {
        for name in ["Graphics 002", "Graphics 004", "Graphics 012"] {
            let mut ui = discover_ui(&bench, &route, &snapshot, layout);
            ui.click(name).unwrap();
            let id = snapshot
                .items
                .iter()
                .find(|item| item.name == name)
                .unwrap()
                .id
                .clone();
            assert_eq!(
                navigated(ui),
                [(Route::App(id), false)],
                "{layout:?}: {name}"
            );
        }
    }
}

/// The sidebar or rail in `style`, drawn in a tall window so every entry is
/// in view.
fn nav_ui<'a>(
    bench: &'a Bench,
    style: NavStyle,
    layout: nav::Layout,
    catalog: Catalog<'a>,
) -> Simulator<'a, Message> {
    static HOME: Route = Route::Discover;
    let ctx = bench.ctx(&HOME, LIST_STEP);
    let view = nav::view(
        &ctx,
        &nav::Nav {
            current: &HOME,
            style,
            layout,
            catalog,
            search: "",
            background: None,
            title: "Hyprnux Store",
            updates: None,
            activity: false,
            sources: true,
        },
        Message::Back,
    );
    Simulator::with_size(
        iced::Settings::default(),
        iced::Size::new(320.0, 1400.0),
        view,
    )
}

/// The top edge of the search field, when it is in the screen.
fn field_top(ui: &mut Simulator<'_, Message>) -> Option<f32> {
    ui.find(super::page::search_field_id())
        .ok()
        .map(|field| field.bounds().y)
}

#[test]
fn the_sidebar_runs_search_discover_installed_then_the_ten_categories_in_order() {
    let snapshot = home_fixture();
    for tag in ["fr", "en"] {
        let bench = Bench::new(tag);
        let mut ui = nav_ui(
            &bench,
            NavStyle::Sidebar,
            nav::Layout::Tinted,
            Catalog::Ready(&snapshot),
        );
        let top = |ui: &mut Simulator<'_, Message>, text: &str| {
            ui.find(text)
                .unwrap_or_else(|_| panic!("{tag}: {text:?} is in the sidebar"))
                .bounds()
                .y
        };
        let mut previous = field_top(&mut ui).expect("the field is on top of the sidebar");
        let mut names = vec![bench.t(keys::NAV_DISCOVER), bench.t(keys::NAV_INSTALLED)];
        names.push(bench.t(keys::NAV_CATEGORIES).to_uppercase());
        names.extend(Category::ALL.map(|category| bench.category_name(category)));
        for name in names {
            let y = top(&mut ui, &name);
            assert!(y > previous, "{tag}: {name:?} at {y}, after {previous}");
            previous = y;
        }
    }
}

#[test]
fn the_sidebar_has_an_updates_entry_and_a_sources_entry() {
    let snapshot = home_fixture();
    for (tag, updates, absent) in [
        (
            "fr",
            "Mises à jour",
            ["Sur cet ordinateur", "Ajouter une source"],
        ),
        ("en", "Updates", ["On this computer", "Add a source"]),
    ] {
        let bench = Bench::new(tag);
        for style in [NavStyle::Sidebar, NavStyle::Rail] {
            let mut ui = nav_ui(
                &bench,
                style,
                nav::Layout::Tinted,
                Catalog::Ready(&snapshot),
            );
            assert!(shows(&mut ui, updates), "{tag}: {updates:?} not in the nav");
            // The foot leads to Sources; the screen's own words stay
            // on the screen.
            if matches!(style, NavStyle::Sidebar) {
                assert!(
                    shows(&mut ui, "Sources"),
                    "{tag}: no Sources in the sidebar"
                );
            }
            for word in absent {
                assert!(!shows(&mut ui, word), "{tag}: {word:?} in the nav");
                assert!(!shows(&mut ui, &word.to_uppercase()), "{tag}: {word:?}");
            }
        }
    }
}

#[test]
fn the_search_field_is_in_the_sidebar_and_in_the_header_only_with_the_rail() {
    let snapshot = home_fixture();
    let bench = Bench::new("fr");
    let route = Route::Category(Category::Video);
    let ctx = bench.ctx(&route, LIST_STEP);
    let header_ui = |field_here: bool| {
        let state = header::State {
            heading: header::heading(
                &route,
                "",
                Catalog::Ready(&snapshot),
                &Found::default(),
                &Shown::default(),
                saturday(),
                &bench.i18n,
            ),
            refine: None,
            search: String::new(),
            back_label: None,
            field_here,
            can_back: true,
            can_forward: false,
            indicator: None,
        };
        let view = header::view(&ctx, &state, Message::Back);
        Simulator::with_size(
            iced::Settings::default(),
            iced::Size::new(1100.0, 200.0),
            view,
        )
    };
    let nav = |style| {
        let catalog = Catalog::Ready(&snapshot);
        nav_ui(&bench, style, nav::Layout::Tinted, catalog)
    };
    // Sidebar: the field is in the nav, not in the header.
    assert!(field_top(&mut nav(NavStyle::Sidebar)).is_some());
    assert!(field_top(&mut header_ui(false)).is_none());
    // Rail: the nav has no room for it, the header holds it.
    assert!(field_top(&mut nav(NavStyle::Rail)).is_none());
    assert!(field_top(&mut header_ui(true)).is_some());
}

#[test]
fn a_category_entry_shows_its_count_unless_the_variant_is_quiet() {
    let snapshot = home_fixture();
    let bench = Bench::new("en");
    let counts = ["14", "2", "1"];
    for (layout, shown) in [
        (nav::Layout::Tinted, true),
        (nav::Layout::Plain, true),
        (nav::Layout::Quiet, false),
    ] {
        let mut ui = nav_ui(&bench, NavStyle::Sidebar, layout, Catalog::Ready(&snapshot));
        for count in counts {
            assert_eq!(shows(&mut ui, count), shown, "{layout:?}: {count}");
        }
    }
    // While the catalog is built there is nothing to count yet.
    let mut ui = nav_ui(
        &bench,
        NavStyle::Sidebar,
        nav::Layout::Tinted,
        Catalog::Loading,
    );
    for count in counts {
        assert!(!shows(&mut ui, count), "loading: {count}");
    }
    assert!(shows(&mut ui, &bench.category_name(Category::Internet)));
}

/// The heading of `route` over `snapshot` in `tag`.
fn heading_of(
    tag: &str,
    route: &Route,
    query: &str,
    snapshot: &Snapshot,
    found: &Found,
) -> Option<header::Heading> {
    header::heading(
        route,
        query,
        Catalog::Ready(snapshot),
        found,
        &Shown::default(),
        saturday(),
        &I18n::builtin_for(tag),
    )
}

#[test]
fn the_header_counts_with_the_plural_of_each_language() {
    let snapshot = home_fixture();
    let says = |tag: &str, category: Category| {
        heading_of(
            tag,
            &Route::Category(category),
            "",
            &snapshot,
            &Found::default(),
        )
        .and_then(|heading| heading.count)
    };
    for tag in ["fr", "en"] {
        assert_eq!(says(tag, Category::Internet).as_deref(), Some("14 apps"));
        assert_eq!(says(tag, Category::Games).as_deref(), Some("2 apps"));
        assert_eq!(says(tag, Category::Audio).as_deref(), Some("1 app"));
        assert_eq!(says(tag, Category::Office), None, "{tag}: no « 0 app »");
    }
    let found = |n: usize| Found {
        apps: vec![0; n],
        counts: crate::catalog::listing::Counts {
            kept: n,
            ..Default::default()
        },
        ..Found::default()
    };
    let results = |tag: &str, n: usize| {
        heading_of(tag, &Route::Search, "fire", &snapshot, &found(n)).and_then(|h| h.count)
    };
    assert_eq!(results("fr", 1).as_deref(), Some("1 résultat"));
    assert_eq!(results("fr", 6).as_deref(), Some("6 résultats"));
    assert_eq!(results("en", 1).as_deref(), Some("1 result"));
    assert_eq!(results("en", 6).as_deref(), Some("6 results"));
    assert_eq!(results("en", 0), None);
    // Installed counts what is installed: 14 apps in the fixture.
    let installed = heading_of("en", &Route::Installed, "", &snapshot, &Found::default());
    assert_eq!(installed.unwrap().count.as_deref(), Some("14 apps"));
}

#[test]
fn the_header_names_its_screen_and_leaves_an_app_page_to_its_own_header() {
    let snapshot = home_fixture();
    let none = Found::default();
    for (tag, category, search) in [
        ("fr", "Catégorie", "Recherche"),
        ("en", "Category", "Search"),
    ] {
        let on = |route: &Route| heading_of(tag, route, "fire", &snapshot, &none);
        let video = on(&Route::Category(Category::Video)).unwrap();
        assert_eq!(video.overline.as_deref(), Some(category), "{tag}");
        let found = on(&Route::Search).unwrap();
        assert_eq!(found.overline.as_deref(), Some(search), "{tag}");
        assert!(found.title.contains("fire"), "{tag}: {}", found.title);
        assert!(on(&Route::Discover).unwrap().overline.is_some());
        assert!(on(&Route::System).is_none());
        assert_eq!(on(&Route::Sources).unwrap().title, "Sources", "{tag}");
        let app = Route::App(crate::catalog::search::DocId::App(
            "org.example.fire000".parse().unwrap(),
        ));
        assert!(on(&app).is_none());
    }
    // Before the catalog is there: the title, no count.
    let loading = header::heading(
        &Route::Category(Category::Video),
        "",
        Catalog::Loading,
        &none,
        &Shown::default(),
        saturday(),
        &I18n::builtin_for("en"),
    )
    .unwrap();
    assert_eq!(loading.title, "Video");
    assert_eq!(loading.count, None);
}

/// How many boxes the header's layout holds in a 1100 px window.
fn header_boxes(bench: &Bench, route: &Route, heading: Option<header::Heading>) -> usize {
    use iced::advanced::layout::{Limits, Node};
    use iced::advanced::renderer::Headless;
    use iced::advanced::widget::Tree;

    fn count(node: &Node) -> usize {
        1 + node.children().iter().map(count).sum::<usize>()
    }
    let ctx = bench.ctx(route, LIST_STEP);
    let state = header::State {
        heading,
        refine: None,
        search: String::new(),
        back_label: None,
        field_here: false,
        can_back: true,
        can_forward: true,
        indicator: None,
    };
    let mut view = header::view(&ctx, &state, Message::Back);
    let renderer = iced::futures::executor::block_on(<iced::Renderer as Headless>::new(
        iced::Font::DEFAULT,
        iced::Pixels(14.0),
        Some("tiny-skia"),
    ))
    .expect("a headless renderer");
    let mut tree = Tree::new(&view);
    let node = view.as_widget_mut().layout(
        &mut tree,
        &renderer,
        &Limits::new(iced::Size::ZERO, iced::Size::new(1100.0, 200.0)),
    );
    count(&node)
}

#[test]
fn the_header_draws_the_overline_and_the_count_it_is_given() {
    let snapshot = home_fixture();
    let bench = Bench::new("en");
    let route = Route::Category(Category::Internet);
    let heading = heading_of("en", &route, "", &snapshot, &Found::default()).unwrap();
    assert_eq!(heading.count.as_deref(), Some("14 apps"));
    let state = |heading: Option<header::Heading>| header::State {
        heading,
        refine: None,
        search: String::new(),
        back_label: None,
        field_here: false,
        can_back: true,
        can_forward: true,
        indicator: None,
    };
    // The overline is a plain text over the title; the title and the count
    // are inside the header line, which a text search does not reach.
    let ctx = bench.ctx(&route, LIST_STEP);
    let mut ui = iced_test::simulator(header::view(
        &ctx,
        &state(Some(heading.clone())),
        Message::Back,
    ));
    assert!(shows(&mut ui, "CATEGORY"));
    let mut bare = heading.clone();
    bare.overline = None;
    let mut ui = iced_test::simulator(header::view(&ctx, &state(Some(bare)), Message::Back));
    assert!(!shows(&mut ui, "CATEGORY"));
    // The count adds a box to the line; no heading adds the whole block.
    let counted = header_boxes(&bench, &route, Some(heading.clone()));
    let without = header_boxes(
        &bench,
        &route,
        Some(header::Heading {
            count: None,
            ..heading
        }),
    );
    assert!(
        counted > without,
        "{counted} boxes with the count, {without} without"
    );
    assert!(without > header_boxes(&bench, &route, None));
}

#[test]
fn the_rail_has_the_section_label_nowhere_but_the_sidebar_has_it() {
    let snapshot = home_fixture();
    for tag in ["fr", "en"] {
        let bench = Bench::new(tag);
        let label = bench.t(keys::NAV_CATEGORIES).to_uppercase();
        for (style, shown) in [(NavStyle::Sidebar, true), (NavStyle::Rail, false)] {
            let catalog = Catalog::Ready(&snapshot);
            let mut ui = nav_ui(&bench, style, nav::Layout::Tinted, catalog);
            assert_eq!(shows(&mut ui, &label), shown, "{tag}: {label:?}");
        }
    }
}

#[test]
fn the_search_count_is_every_match_the_filters_keep_not_what_the_lists_hold() {
    use super::search::MAIN_LIMIT;
    let snapshot = test_fire_snapshot(MAIN_LIMIT + 280);
    let found = search::find(&snapshot, "fire");
    assert_eq!(found.apps.len(), MAIN_LIMIT, "the list stops at its limit");
    assert!(
        found.counts.kept > MAIN_LIMIT + 280,
        "{}",
        found.counts.kept
    );
    for (tag, results) in [("en", "results"), ("fr", "résultats")] {
        let heading = heading_of(tag, &Route::Search, "fire", &snapshot, &found).unwrap();
        let want = format!("{} {results}", found.counts.kept);
        assert_eq!(heading.count.as_deref(), Some(want.as_str()), "{tag}");
    }
}

#[test]
fn the_installed_count_is_the_apps_not_the_tools() {
    let components = "\
        <component type=\"desktop-application\"><id>org.example.one</id><name>One</name>\
        <summary>A public test app</summary><pkgname>one</pkgname></component>\
        <component type=\"desktop-application\"><id>org.example.two</id><name>Two</name>\
        <summary>A public test app</summary><pkgname>two</pkgname></component>\
        <component type=\"console-application\"><id>org.example.tool</id><name>Tool</name>\
        <summary>A public test tool</summary><pkgname>tool</pkgname></component>";
    let packages: Vec<(String, bool)> = ["one", "two", "tool"]
        .iter()
        .map(|name| (name.to_string(), true))
        .collect();
    let snapshot = test_snapshot_of(components, &packages);
    assert_eq!(snapshot.installed.apps.len(), 2);
    assert_eq!(snapshot.installed.tools.len(), 1);
    let heading = heading_of("en", &Route::Installed, "", &snapshot, &Found::default());
    assert_eq!(heading.unwrap().count.as_deref(), Some("2 apps"));
}

/// The header of a category page, tools and chips included, over `listed`.
fn tools_header<'a>(
    bench: &'a Bench,
    route: &'a Route,
    listed: &'a Listed,
) -> Element<'a, Message> {
    let ctx = bench.ctx(route, LIST_STEP);
    let state = header::State {
        heading: Some(header::Heading {
            overline: Some("Category".to_string()),
            title: "Network".to_string(),
            count: Some("3 apps".to_string()),
        }),
        refine: Some(&listed.bar),
        search: String::new(),
        back_label: None,
        field_here: false,
        can_back: true,
        can_forward: false,
        indicator: None,
    };
    header::view(&ctx, &state, Message::Back)
}

fn free_query() -> ListQuery {
    let mut query = ListQuery::new(Context::Category);
    query.filters.free_only = true;
    query
}

fn refinements(ui: Simulator<'_, Message>) -> Vec<super::refine::Refine> {
    ui.into_messages()
        .filter_map(|message| match message {
            Message::Refine(change) => Some(change),
            _ => None,
        })
        .collect()
}

#[test]
fn the_header_of_a_category_has_the_sort_and_filters_tools_and_a_chip_per_filter_on() {
    use crate::catalog::license::LicenseKind::Free;
    let snapshot = super::test_licensed_snapshot(&[Some(("MIT", Free)), None]);
    for (tag, sort, filters, chip) in [
        ("en", "A–Z", "Filters", "Free software only"),
        ("fr", "A–Z", "Filtres", "Libre uniquement"),
    ] {
        let bench = Bench::new(tag);
        let route = Route::Category(Category::Internet);
        let off = Listed::new(&bench, &snapshot, Category::Internet);
        let mut ui = Simulator::with_size(
            iced::Settings::default(),
            iced::Size::new(1100.0, 300.0),
            tools_header(&bench, &route, &off),
        );
        assert!(shows(&mut ui, sort), "{tag}: the sort, A–Z by default");
        assert!(shows(&mut ui, filters), "{tag}");
        assert!(!shows(&mut ui, chip), "{tag}: no filter, no chip");

        let on = Listed::with(
            &bench,
            &snapshot,
            Category::Internet,
            free_query(),
            Level::Basic,
        );
        let mut ui = Simulator::with_size(
            iced::Settings::default(),
            iced::Size::new(1100.0, 300.0),
            tools_header(&bench, &route, &on),
        );
        assert!(shows(&mut ui, chip), "{tag}: the filter's chip");
    }
}

fn picks_query() -> ListQuery {
    let mut query = ListQuery::new(Context::Category);
    query.filters.picks_only = true;
    query
}

/// The toolbar's tools alone, as the header lays them out wide.
fn tools_row<'a>(bench: &'a Bench, route: &'a Route, listed: &'a Listed) -> Element<'a, Message> {
    let ctx = bench.ctx(route, LIST_STEP);
    iced::widget::row(super::refine::tools(&ctx, &listed.bar, false)).into()
}

/// The chips line alone.
fn chips_row<'a>(bench: &'a Bench, route: &'a Route, listed: &'a Listed) -> Element<'a, Message> {
    let ctx = bench.ctx(route, LIST_STEP);
    iced::widget::row(super::refine::chips(&ctx, &listed.bar)).into()
}

#[test]
fn the_picks_pill_is_on_the_toolbar_only_when_something_is_picked() {
    let route = Route::Category(Category::Internet);
    for (tag, label) in [("fr", "Choix de Hyprnux"), ("en", "Hyprnux picks")] {
        let bench = Bench::new(tag);
        assert_eq!(bench.t(keys::PICK_FILTER), label);
        for level in [Level::Basic, Level::Advanced] {
            for picked in [true, false] {
                let snapshot = one_app(picked);
                let listed = Listed::with(
                    &bench,
                    &snapshot,
                    Category::Internet,
                    ListQuery::new(Context::Category),
                    level,
                );
                let mut ui = iced_test::simulator(tools_row(&bench, &route, &listed));
                let at = format!("{tag} {level:?} picked={picked}");
                assert_eq!(shows(&mut ui, label), picked, "{at}");
                // The sort and the Filters button are there either way.
                assert!(shows(&mut ui, "A–Z"), "{at}");
            }
        }
    }
}

#[test]
fn pressing_the_picks_pill_turns_the_filter_on_and_pressing_it_again_turns_it_off() {
    use super::refine::Refine;
    let snapshot = one_app(true);
    let bench = Bench::new("en");
    let route = Route::Category(Category::Internet);
    let off = Listed::with(
        &bench,
        &snapshot,
        Category::Internet,
        ListQuery::new(Context::Category),
        Level::Basic,
    );
    let mut ui = iced_test::simulator(tools_row(&bench, &route, &off));
    ui.click("Hyprnux picks").unwrap();
    assert_eq!(refinements(ui), [Refine::PicksOnly(true)]);
    let on = Listed::with(
        &bench,
        &snapshot,
        Category::Internet,
        picks_query(),
        Level::Basic,
    );
    let mut ui = iced_test::simulator(tools_row(&bench, &route, &on));
    ui.click("Hyprnux picks").unwrap();
    assert_eq!(refinements(ui), [Refine::PicksOnly(false)]);
}

#[test]
fn the_picks_chip_shows_while_the_filter_is_on_and_takes_it_off() {
    use super::refine::Refine;
    let snapshot = one_app(true);
    for (tag, label) in [("fr", "Choix de Hyprnux"), ("en", "Hyprnux picks")] {
        let bench = Bench::new(tag);
        let route = Route::Category(Category::Internet);
        let off = Listed::new(&bench, &snapshot, Category::Internet);
        let mut ui = iced_test::simulator(chips_row(&bench, &route, &off));
        assert!(!shows(&mut ui, label), "{tag}: off, no chip");
        let on = Listed::with(
            &bench,
            &snapshot,
            Category::Internet,
            picks_query(),
            Level::Basic,
        );
        let mut ui = iced_test::simulator(chips_row(&bench, &route, &on));
        assert!(shows(&mut ui, label), "{tag}: the chip");
        ui.click(label).unwrap();
        assert_eq!(refinements(ui), [Refine::PicksOnly(false)], "{tag}");
    }
}

#[test]
fn a_category_the_picks_filter_empties_offers_to_take_it_off() {
    use super::refine::Refine;
    use crate::catalog::listing::FilterKind;
    // The filter on with no pick left (the snapshot changed under it).
    let snapshot = one_app(false);
    let route = Route::Category(Category::Internet);
    let bench = Bench::new("en");
    let ctx = bench.ctx(&route, LIST_STEP);
    let listed = Listed::with(
        &bench,
        &snapshot,
        Category::Internet,
        picks_query(),
        Level::Basic,
    );
    let mut ui = iced_test::simulator(categories::page(
        &ctx,
        Catalog::Ready(&snapshot),
        Category::Internet,
        listed.look(),
    ));
    assert!(shows(&mut ui, "No app matches these filters"));
    ui.click("Without “Hyprnux picks”: 1 app").unwrap();
    assert_eq!(refinements(ui), [Refine::Remove(FilterKind::Picks)]);
}

#[test]
fn pressing_a_chip_takes_its_filter_off() {
    use super::refine::Refine;
    use crate::catalog::license::LicenseKind::Free;
    let snapshot = super::test_licensed_snapshot(&[Some(("MIT", Free)), None]);
    let bench = Bench::new("en");
    let route = Route::Category(Category::Internet);
    let on = Listed::with(
        &bench,
        &snapshot,
        Category::Internet,
        free_query(),
        Level::Basic,
    );
    let mut ui = Simulator::with_size(
        iced::Settings::default(),
        iced::Size::new(1100.0, 300.0),
        tools_header(&bench, &route, &on),
    );
    ui.click("Free software only").unwrap();
    assert_eq!(refinements(ui), [Refine::FreeOnly(false)]);
}

#[test]
fn the_filters_window_has_the_free_row_with_its_basis_and_the_footer_and_no_source_in_basic() {
    use crate::catalog::license::LicenseKind::Free;
    let snapshot = super::test_licensed_snapshot(&[Some(("MIT", Free)), None]);
    for (tag, free, basis, unknown, reset, done) in [
        (
            "en",
            "Free software only",
            "Based on the declared license",
            "1 with no information",
            "Reset",
            "Done",
        ),
        (
            "fr",
            "Libre uniquement",
            "D’après la licence déclarée",
            "1 sans information",
            "Réinitialiser",
            "Terminé",
        ),
    ] {
        let bench = Bench::new(tag);
        let route = Route::Category(Category::Internet);
        let listed = Listed::new(&bench, &snapshot, Category::Internet).opened(
            &bench,
            Open {
                filters: true,
                sort: false,
            },
        );
        let mut ui = Simulator::with_size(
            iced::Settings::default(),
            iced::Size::new(1100.0, 600.0),
            tools_header(&bench, &route, &listed),
        );
        assert!(shows(&mut ui, free), "{tag}: the row");
        let note = format!("{basis} · {unknown}");
        assert!(shows(&mut ui, &note), "{tag}: where the answer comes from");
        assert!(shows(&mut ui, reset) && shows(&mut ui, done), "{tag}");
        assert!(!shows(&mut ui, "Source"), "{tag}: Basic has no Source");
        // None of the filters the data cannot back.
        for absent in ["Verified", "Vérifié", "Sandboxed", "Isolée", "Hyprnux"] {
            assert!(!shows(&mut ui, absent), "{tag}: {absent}");
        }
    }
}

#[test]
fn the_source_row_of_the_filters_window_shows_with_two_sources_in_advanced_only() {
    use crate::catalog::license::LicenseKind::Free;
    use crate::ident::SourceId::Flatpak;
    let mut snapshot = super::test_licensed_snapshot(&[Some(("MIT", Free)), None]);
    let build = |snapshot: &Snapshot, level, bench: &Bench| {
        Listed::with(
            bench,
            snapshot,
            Category::Internet,
            ListQuery::new(Context::Category),
            level,
        )
        .opened(
            bench,
            Open {
                filters: true,
                sort: false,
            },
        )
    };
    let bench = Bench::new("en");
    let route = Route::Category(Category::Internet);
    let sees_source = |listed: &Listed| {
        let mut ui = Simulator::with_size(
            iced::Settings::default(),
            iced::Size::new(1100.0, 600.0),
            tools_header(&bench, &route, listed),
        );
        (shows(&mut ui, "Source"), shows(&mut ui, "Flatpak 1"))
    };
    // One source: no row, in either level.
    assert_eq!(
        sees_source(&build(&snapshot, Level::Advanced, &bench)),
        (false, false)
    );
    // Two: Advanced has the row, Basic still not.
    snapshot
        .items
        .iter_mut()
        .find(|item| item.name == "Network 001")
        .unwrap()
        .sources = vec![crate::catalog::snapshot::ItemSource {
        source: Flatpak,
        repos: Vec::new(),
    }];
    assert_eq!(
        sees_source(&build(&snapshot, Level::Advanced, &bench)),
        (true, true)
    );
    assert_eq!(
        sees_source(&build(&snapshot, Level::Basic, &bench)),
        (false, false)
    );
}

/// Presses Escape on `view` and says what became of it: the messages the
/// widgets sent and whether a plain `Escape` still reaches the app as a
/// shortcut.
fn escape_on(view: Element<'_, Message>) -> (Vec<Message>, Option<super::shortcuts::Shortcut>) {
    escape_with(view, None)
}

/// [`escape_on`] with the widget `focused` holding the focus first.
fn escape_with(
    view: Element<'_, Message>,
    focused: Option<iced::widget::Id>,
) -> (Vec<Message>, Option<super::shortcuts::Shortcut>) {
    use iced::event::Status;
    let mut renderer = iced_test::futures::futures::executor::block_on(
        <iced::Renderer as Headless>::new(iced::Font::DEFAULT, iced::Pixels(14.0), None),
    )
    .expect("a headless renderer");
    let mut screen = UserInterface::build(
        view,
        iced::Size::new(1100.0, 600.0),
        Cache::default(),
        &mut renderer,
    );
    if let Some(id) = focused {
        screen.operate(&renderer, &mut focus(id));
    }
    let events: Vec<_> = iced_test::simulator::tap_key(Named::Escape, None).collect();
    let mut messages = Vec::new();
    let (_, statuses) = screen.update(
        &events,
        iced::mouse::Cursor::Unavailable,
        &mut renderer,
        &mut Null,
        &mut messages,
    );
    let pressed = events
        .iter()
        .zip(statuses)
        .find(|(event, _)| {
            matches!(
                event,
                iced::Event::Keyboard(iced::keyboard::Event::KeyPressed { .. })
            )
        })
        .map(|(event, status): (&iced::Event, Status)| (event.clone(), status))
        .expect("the key press");
    (
        messages,
        super::shortcuts::Shortcut::from_event(pressed.0, pressed.1),
    )
}

#[test]
fn the_browse_button_of_a_search_with_no_result_opens_discover() {
    let snapshot = fire_one_free();
    let route = Route::Search;
    for tag in ["fr", "en"] {
        let bench = Bench::new(tag);
        let none = Searched::of(
            &bench,
            &snapshot,
            "zzzzzz",
            &search_query(Sort::Relevance, false),
            Level::Basic,
            Open::default(),
        );
        let mut ui = iced_test::simulator(none.screen(&bench, &route, &snapshot, "zzzzzz"));
        ui.click(bench.t(keys::SEARCH_NONE_BROWSE).as_str())
            .unwrap();
        assert_eq!(navigated(ui), [(Route::Discover, false)], "{tag}");
    }
}

#[test]
fn escape_taken_by_the_open_filters_window_is_not_a_shortcut_so_the_search_stays() {
    use super::shortcuts::Shortcut;
    use crate::catalog::license::LicenseKind::Free;
    let snapshot = super::test_licensed_snapshot(&[Some(("MIT", Free)), None]);
    let bench = Bench::new("en");
    let route = Route::Category(Category::Internet);
    let open = Listed::new(&bench, &snapshot, Category::Internet).opened(
        &bench,
        Open {
            filters: true,
            sort: false,
        },
    );
    let (messages, shortcut) = escape_on(tools_header(&bench, &route, &open));
    assert!(
        messages
            .iter()
            .any(|message| matches!(message, Message::FiltersOpen(false))),
        "the window closes: {messages:?}"
    );
    assert_eq!(shortcut, None, "Escape was the window's, not Clear or Back");
    // With the window shut, nothing claims it: it is the app's shortcut.
    let shut = Listed::new(&bench, &snapshot, Category::Internet);
    let (messages, shortcut) = escape_on(tools_header(&bench, &route, &shut));
    assert!(messages.is_empty(), "{messages:?}");
    assert_eq!(shortcut, Some(Shortcut::Escape));
}

#[test]
fn the_category_cards_show_the_license_and_the_source_only_in_advanced() {
    use crate::catalog::license::LicenseKind::Free;
    let snapshot = super::test_licensed_snapshot(&[Some(("GPL-3.0-only", Free)), None]);
    let route = Route::Category(Category::Internet);
    for cards in [Cards::Feature, Cards::Tile, Cards::Row] {
        for (tag, source) in [
            ("en", "Arch repository (extra)"),
            ("fr", "Dépôt Arch (extra)"),
        ] {
            let bench = Bench::new(tag);
            let ctx = bench.ctx(&route, LIST_STEP);
            let seen = |level| {
                let mut listed = Listed::with(
                    &bench,
                    &snapshot,
                    Category::Internet,
                    ListQuery::new(Context::Category),
                    level,
                );
                listed.cards = cards;
                let mut ui = iced_test::simulator(categories::page(
                    &ctx,
                    Catalog::Ready(&snapshot),
                    Category::Internet,
                    listed.look(),
                ));
                (
                    shows(&mut ui, "Network 000"),
                    shows(&mut ui, "GPL-3.0-only"),
                    shows(&mut ui, source),
                )
            };
            assert_eq!(seen(Level::Basic), (true, true, false), "{cards:?} {tag}");
            assert_eq!(seen(Level::Advanced), (true, true, true), "{cards:?} {tag}");
        }
    }
}

/// One network app declaring a free license, picked when `picked`.
fn one_app(picked: bool) -> Snapshot {
    use crate::catalog::license::LicenseKind::Free;
    use crate::catalog::snapshot::Endorsement;
    let mut snapshot = super::test_licensed_snapshot(&[Some(("GPL-3.0-only", Free))]);
    snapshot.items[0].endorsement = picked.then_some(Endorsement::Pick);
    snapshot
}

#[test]
fn a_picked_app_s_card_says_so_first_on_every_card_at_both_levels() {
    let route = Route::Category(Category::Internet);
    for picked in [true, false] {
        let snapshot = one_app(picked);
        for cards in [Cards::Feature, Cards::Tile, Cards::Row] {
            for (tag, label) in [("fr", "Choix de Hyprnux"), ("en", "Hyprnux pick")] {
                let bench = Bench::new(tag);
                assert_eq!(bench.t(keys::PICK_LABEL), label);
                let ctx = bench.ctx(&route, LIST_STEP);
                for level in [Level::Basic, Level::Advanced] {
                    let mut listed = Listed::with(
                        &bench,
                        &snapshot,
                        Category::Internet,
                        ListQuery::new(Context::Category),
                        level,
                    );
                    listed.cards = cards;
                    let mut ui = iced_test::simulator(categories::page(
                        &ctx,
                        Catalog::Ready(&snapshot),
                        Category::Internet,
                        listed.look(),
                    ));
                    let at = format!("{cards:?} {tag} {level:?} picked={picked}");
                    assert!(shows(&mut ui, "Network 000"), "{at}");
                    assert_eq!(shows(&mut ui, label), picked, "{at}");
                    if picked {
                        // The first badge: before the license.
                        assert!(
                            left_of(&mut ui, label) < left_of(&mut ui, "GPL-3.0-only"),
                            "{at}"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn a_picked_app_s_search_row_says_so_and_no_other_row_does() {
    use crate::catalog::snapshot::Endorsement;
    let mut snapshot = fire_one_free();
    let route = Route::Search;
    for item in &mut snapshot.items {
        if item.name == "Fire 001" {
            item.endorsement = Some(Endorsement::Pick);
        }
    }
    for (tag, label) in [("fr", "Choix de Hyprnux"), ("en", "Hyprnux pick")] {
        let bench = Bench::new(tag);
        for level in [Level::Basic, Level::Advanced] {
            let searched = Searched::new(
                &bench,
                &snapshot,
                &search_query(Sort::Name, false),
                level,
                Open::default(),
            );
            let mut ui = iced_test::simulator(searched.screen(&bench, &route, &snapshot, "fire"));
            assert!(shows(&mut ui, label), "{tag} {level:?}");
            // On Fire 001's row only: the rows are A–Z, one under another.
            let top =
                |ui: &mut Simulator<'_, Message>, text: &str| ui.find(text).unwrap().bounds().y;
            let mark = top(&mut ui, label);
            assert!(mark >= top(&mut ui, "Fire 001"), "{tag} {level:?}");
            assert!(mark < top(&mut ui, "Fire 002"), "{tag} {level:?}");
        }
    }
}

#[test]
fn a_category_the_filters_empty_says_so_and_offers_to_take_each_filter_off() {
    use super::refine::Refine;
    use crate::catalog::license::LicenseKind::NonFree;
    use crate::catalog::listing::FilterKind;
    let snapshot = super::test_licensed_snapshot(&[Some(("Proprietary", NonFree)), None]);
    let route = Route::Category(Category::Internet);
    for (tag, title, button) in [
        (
            "en",
            "No app matches these filters",
            "Without “Free software only”: 2 apps",
        ),
        (
            "fr",
            "Aucune app ne correspond à ces filtres",
            "Sans «\u{a0}Libre uniquement\u{a0}»\u{a0}: 2 apps",
        ),
    ] {
        let bench = Bench::new(tag);
        let ctx = bench.ctx(&route, LIST_STEP);
        let listed = Listed::with(
            &bench,
            &snapshot,
            Category::Internet,
            free_query(),
            Level::Basic,
        );
        let mut ui = iced_test::simulator(categories::page(
            &ctx,
            Catalog::Ready(&snapshot),
            Category::Internet,
            listed.look(),
        ));
        assert!(shows(&mut ui, title), "{tag}");
        assert!(!shows(&mut ui, "Network 000"), "{tag}: no card");
        assert!(!shows(&mut ui, &bench.t(keys::CATEGORY_EMPTY)), "{tag}");
        ui.click(button).unwrap();
        assert_eq!(refinements(ui), [Refine::Remove(FilterKind::Free)], "{tag}");
    }
}

#[test]
fn the_cards_variant_defaults_to_the_feature_card() {
    assert_eq!(Cards::from_variant(None), Cards::Feature);
    assert_eq!(Cards::from_variant(Some("tile")), Cards::Tile);
    assert_eq!(Cards::from_variant(Some("row")), Cards::Row);
    #[cfg(debug_assertions)]
    assert_eq!(Cards::VARIANTS[0], "feature");
}

/// A search for « fire » as the app keeps it: what the filters keep, and the
/// strings of the tools over it.
struct Searched {
    found: Found,
    bar: Bar,
    level: Level,
}

impl Searched {
    fn new(bench: &Bench, snapshot: &Snapshot, list: &ListQuery, level: Level, open: Open) -> Self {
        Self::of(bench, snapshot, "fire", list, level, open)
    }

    fn of(
        bench: &Bench,
        snapshot: &Snapshot,
        query: &str,
        list: &ListQuery,
        level: Level,
        open: Open,
    ) -> Self {
        let found = search::find_with(snapshot, query, list);
        let basis = super::refine::Basis {
            context: Context::Search,
            query: list,
            counts: &found.counts,
            widen: &found.widen,
        };
        let bar = Bar::new(&bench.i18n, level, basis, open);
        Self { found, bar, level }
    }

    fn look(&self) -> search::PageLook<'_> {
        search::PageLook {
            layout: search::Layout::Rows,
            pill: Pill::Page,
            level: self.level,
            bar: &self.bar,
        }
    }

    fn screen<'a>(
        &'a self,
        bench: &'a Bench,
        route: &'a Route,
        snapshot: &'a Snapshot,
        query: &str,
    ) -> Element<'a, Message> {
        let ctx = bench.ctx(route, LIST_STEP);
        search::view(
            &ctx,
            Catalog::Ready(snapshot),
            query,
            &self.found,
            false,
            self.look(),
        )
    }
}

fn search_query(sort: Sort, free_only: bool) -> ListQuery {
    let mut query = ListQuery::new(Context::Search);
    query.sort = sort;
    query.filters.free_only = free_only;
    query
}

/// Three fire apps, `Fire 000` the only one declaring a free license.
fn fire_one_free() -> Snapshot {
    use crate::catalog::license::{License, LicenseKind};
    let mut snapshot = test_fire_snapshot(3);
    for item in &mut snapshot.items {
        if item.name == "Fire 000" {
            item.license = Some(License {
                custom: false,
                text: "GPL-3.0-only".to_string(),
                kind: LicenseKind::Free,
            });
        }
    }
    snapshot
}

/// The header of the search for « fire », its tools and chips over `searched`
/// (and the search field, as in the rail, when `field_here`).
fn search_header<'a>(
    bench: &'a Bench,
    route: &'a Route,
    snapshot: &'a Snapshot,
    searched: &'a Searched,
    field_here: bool,
) -> Element<'a, Message> {
    let ctx = bench.ctx(route, LIST_STEP);
    let state = header::State {
        heading: header::heading(
            route,
            "fire",
            Catalog::Ready(snapshot),
            &searched.found,
            &Shown::default(),
            saturday(),
            &bench.i18n,
        ),
        refine: Some(&searched.bar),
        search: "fire".to_string(),
        back_label: None,
        field_here,
        can_back: true,
        can_forward: false,
        indicator: None,
    };
    header::view(&ctx, &state, Message::Back)
}

#[test]
fn the_search_header_has_the_relevance_sort_and_a_chip_with_add_and_widen_links_when_a_filter_is_on(
) {
    use super::refine::Refine;
    use crate::catalog::listing::FilterKind;
    let snapshot = fire_one_free();
    let route = Route::Search;
    for (tag, sort, chip, add, link) in [
        (
            "en",
            "Relevance",
            "Free software only",
            "Add a filter",
            "Without “Free software only”: {n} results",
        ),
        (
            "fr",
            "Pertinence",
            "Libre uniquement",
            "Ajouter un filtre",
            "Sans «\u{a0}Libre uniquement\u{a0}»\u{a0}: {n} résultats",
        ),
    ] {
        let bench = Bench::new(tag);
        let off = Searched::new(
            &bench,
            &snapshot,
            &search_query(Sort::Relevance, false),
            Level::Basic,
            Open::default(),
        );
        let mut ui = Simulator::with_size(
            iced::Settings::default(),
            iced::Size::new(1300.0, 300.0),
            search_header(&bench, &route, &snapshot, &off, false),
        );
        assert!(shows(&mut ui, sort), "{tag}: Relevance is the default");
        assert!(!shows(&mut ui, chip) && !shows(&mut ui, add), "{tag}");

        let on = Searched::new(
            &bench,
            &snapshot,
            &search_query(Sort::Relevance, true),
            Level::Basic,
            Open::default(),
        );
        let n = on.found.widen[0].results;
        assert!(n > on.found.counts.kept);
        let link = link.replace("{n}", &n.to_string());
        let mut ui = Simulator::with_size(
            iced::Settings::default(),
            iced::Size::new(1300.0, 300.0),
            search_header(&bench, &route, &snapshot, &on, false),
        );
        assert!(shows(&mut ui, chip), "{tag}: the chip");
        assert!(
            !shows(&mut ui, add),
            "{tag}: Free is Basic's only filter and it is on"
        );
        assert!(shows(&mut ui, &link), "{tag}: the link, {link}");
        ui.click(link.as_str()).unwrap();
        assert_eq!(
            refinements(ui),
            [Refine::Remove(FilterKind::Free)],
            "{tag}: the link takes the filter off"
        );
        // With a source still to choose (Advanced, two sources), « Ajouter un
        // filtre » is there and opens the Filters window.
        let mut two = fire_one_free();
        two.items[1].sources = vec![crate::catalog::snapshot::ItemSource {
            source: crate::ident::SourceId::Flatpak,
            repos: Vec::new(),
        }];
        let on = Searched::new(
            &bench,
            &two,
            &search_query(Sort::Relevance, true),
            Level::Advanced,
            Open::default(),
        );
        let mut ui = Simulator::with_size(
            iced::Settings::default(),
            iced::Size::new(1300.0, 300.0),
            search_header(&bench, &route, &two, &on, false),
        );
        assert!(shows(&mut ui, add), "{tag}: add a filter");
        ui.click(add).unwrap();
        let opened: Vec<_> = ui
            .into_messages()
            .filter(|message| matches!(message, Message::FiltersOpen(true)))
            .collect();
        assert_eq!(opened.len(), 1, "{tag}");
    }
}

#[test]
fn the_search_rows_show_the_license_and_the_source_only_in_advanced() {
    let snapshot = fire_one_free();
    let route = Route::Search;
    for (tag, source) in [
        ("en", "Arch repository (extra)"),
        ("fr", "Dépôt Arch (extra)"),
    ] {
        let bench = Bench::new(tag);
        let seen = |level| {
            let searched = Searched::new(
                &bench,
                &snapshot,
                &search_query(Sort::Relevance, false),
                level,
                Open::default(),
            );
            let mut ui = iced_test::simulator(searched.screen(&bench, &route, &snapshot, "fire"));
            (
                shows(&mut ui, "Fire 000"),
                shows(&mut ui, "GPL-3.0-only"),
                shows(&mut ui, source),
            )
        };
        assert_eq!(seen(Level::Basic), (true, true, false), "{tag}");
        assert_eq!(seen(Level::Advanced), (true, true, true), "{tag}");
    }
}

#[test]
fn a_search_with_results_only_in_the_fold_shows_them_as_the_list_with_no_closed_header() {
    use crate::catalog::license::{License, LicenseKind};
    let mut snapshot = test_fire_snapshot(3);
    for item in &mut snapshot.items {
        if item.name == "firewall-stack" {
            item.license = Some(License {
                custom: false,
                text: "MIT".to_string(),
                kind: LicenseKind::Free,
            });
        }
    }
    let route = Route::Search;
    for tag in ["en", "fr"] {
        let bench = Bench::new(tag);
        let more = bench.t(keys::SEARCH_MORE);
        let searched = Searched::new(
            &bench,
            &snapshot,
            &search_query(Sort::Relevance, true),
            Level::Basic,
            Open::default(),
        );
        assert!(searched.found.apps.is_empty() && searched.found.tools.is_empty());
        assert_eq!(searched.found.more.len(), 1);
        // The list is open (the screen is built with the fold closed).
        let mut ui = iced_test::simulator(searched.screen(&bench, &route, &snapshot, "fire"));
        assert!(
            shows(&mut ui, "firewall-stack"),
            "{tag}: the result is listed"
        );
        assert!(
            !shows_header(&mut ui, &more),
            "{tag}: no closed fold header"
        );
        assert_eq!(searched.found.first(), Some(searched.found.more[0]));
    }
}

#[test]
fn a_search_the_filters_empty_says_so_offers_each_filter_off_and_three_apps() {
    use super::refine::Refine;
    use crate::catalog::license::LicenseKind::NonFree;
    use crate::catalog::listing::FilterKind;
    let mut snapshot = test_fire_snapshot(5);
    for item in &mut snapshot.items {
        item.license = Some(crate::catalog::license::License {
            custom: false,
            text: "Proprietary".to_string(),
            kind: NonFree,
        });
    }
    let route = Route::Search;
    for (tag, title, hint, button, section) in [
        (
            "en",
            "No results with these filters",
            "Taking off one of these filters may be enough.",
            "Without “Free software only”: {n} results",
            "Without “Free software only”",
        ),
        (
            "fr",
            "Aucun résultat avec ces filtres",
            "Retirer l’un de ces filtres peut suffire.",
            "Sans «\u{a0}Libre uniquement\u{a0}»\u{a0}: {n} résultats",
            "Sans «\u{a0}Libre uniquement\u{a0}»",
        ),
    ] {
        let bench = Bench::new(tag);
        let searched = Searched::new(
            &bench,
            &snapshot,
            &search_query(Sort::Relevance, true),
            Level::Basic,
            Open::default(),
        );
        assert!(searched.found.is_empty());
        let n = searched.found.widen[0].results;
        let button = button.replace("{n}", &n.to_string());
        let mut ui = iced_test::simulator(searched.screen(&bench, &route, &snapshot, "fire"));
        assert!(shows(&mut ui, title), "{tag}");
        assert!(shows(&mut ui, hint), "{tag}");
        assert!(shows(&mut ui, &button), "{tag}: {button}");
        assert!(shows(&mut ui, section), "{tag}: the suggestions' title");
        for name in ["Fire 000", "Fire 001", "Fire 002"] {
            assert!(shows(&mut ui, name), "{tag}: {name}");
        }
        assert!(!shows(&mut ui, "Fire 003"), "{tag}: three, not more");
        assert!(
            !shows(&mut ui, &bench.t(keys::SEARCH_NONE_BROWSE)),
            "{tag}: not today's hints"
        );
        ui.click(button.as_str()).unwrap();
        assert_eq!(refinements(ui), [Refine::Remove(FilterKind::Free)], "{tag}");
    }
}

#[test]
fn a_search_with_no_filter_or_no_match_keeps_the_browse_hint() {
    let snapshot = fire_one_free();
    let route = Route::Search;
    let bench = Bench::new("en");
    // Nothing matches, no filter.
    let none = Searched::of(
        &bench,
        &snapshot,
        "zzzzzz",
        &search_query(Sort::Relevance, false),
        Level::Basic,
        Open::default(),
    );
    let mut ui = iced_test::simulator(none.screen(&bench, &route, &snapshot, "zzzzzz"));
    assert!(shows(&mut ui, &bench.t(keys::SEARCH_NONE_BROWSE)));
    // Nothing matches and a filter is on: nothing to widen, the same hint.
    let filtered = Searched::of(
        &bench,
        &snapshot,
        "zzzzzz",
        &search_query(Sort::Relevance, true),
        Level::Basic,
        Open::default(),
    );
    let mut ui = iced_test::simulator(filtered.screen(&bench, &route, &snapshot, "zzzzzz"));
    assert!(shows(&mut ui, &bench.t(keys::SEARCH_NONE_BROWSE)));
    assert!(!shows(&mut ui, "No results with these filters"));
}

#[test]
fn escape_taken_by_the_open_filters_window_does_not_clear_the_search_on_a_search_page() {
    use crate::app::Message::{FiltersOpen, SearchKey};
    use hyprnux_ui::primitives::SearchFieldKey;
    let snapshot = fire_one_free();
    let route = Route::Search;
    let bench = Bench::new("en");
    let header = |open: bool| {
        Searched::new(
            &bench,
            &snapshot,
            &search_query(Sort::Relevance, true),
            Level::Basic,
            Open {
                filters: open,
                sort: false,
            },
        )
    };
    // The rail: the search field, holding the focus and some text, is in
    // the header beside the tools.
    let open = header(true);
    let (messages, shortcut) = escape_with(
        search_header(&bench, &route, &snapshot, &open, true),
        Some(super::page::search_field_id()),
    );
    assert!(
        messages.iter().any(|m| matches!(m, FiltersOpen(false))),
        "the window closes: {messages:?}"
    );
    assert!(
        !messages
            .iter()
            .any(|m| matches!(m, SearchKey(SearchFieldKey::Escape))),
        "the field never saw it: {messages:?}"
    );
    assert_eq!(
        shortcut, None,
        "nor is it the Escape that clears the search"
    );
    // Window shut: the plain Escape in the field keeps its behaviour, the
    // field reports it (the app then clears the search).
    let shut = header(false);
    let (messages, _) = escape_with(
        search_header(&bench, &route, &snapshot, &shut, true),
        Some(super::page::search_field_id()),
    );
    assert!(
        messages
            .iter()
            .any(|m| matches!(m, SearchKey(SearchFieldKey::Escape))),
        "{messages:?}"
    );
}

/// While the window's check of the AUR's catalogue runs, a search says so
/// under the header where its apps would be, after the results (or after
/// « nothing found »), at either level: which levels are given a state at
/// all is the window's (`community_state_shown`). A failed check says so
/// calmly with « Réessayer », whose press asks for a new check, and
/// Advanced adds why.
#[test]
fn a_search_says_while_the_community_catalogue_loads_or_failed() {
    use crate::app::CatalogueMsg;
    use crate::aur::check::Shown as Check;
    let snapshot = test_fire_snapshot(3);
    let route = Route::Search;
    let list = ListQuery::new(Context::Search);
    for tag in ["en", "fr"] {
        let bench = Bench::new(tag);
        let loading = bench.t(keys::CATALOG_COMMUNITY_LOADING);
        let header = bench.t(keys::SEARCH_COMMUNITY);
        let retry = bench.t(keys::CATALOG_COMMUNITY_RETRY);
        let offline = bench.t(keys::CATALOG_COMMUNITY_OFFLINE);
        let why = bench.i18n.t_with(
            keys::CATALOG_COMMUNITY_ADVANCED_CAUSE,
            &[("cause", "offline")],
        );
        for query in ["fire", "nothing-like-it"] {
            for level in [Level::Basic, Level::Advanced] {
                let searched =
                    Searched::of(&bench, &snapshot, query, &list, level, Open::default());
                let draw = |shown: Check| {
                    let mut ctx = bench.ctx(&route, LIST_STEP);
                    ctx.aur_catalogue = shown;
                    Simulator::with_size(
                        iced::Settings::default(),
                        iced::Size::new(1100.0, 1600.0),
                        search::view(
                            &ctx,
                            Catalog::Ready(&snapshot),
                            query,
                            &searched.found,
                            false,
                            searched.look(),
                        ),
                    )
                };
                let advanced = level.is_advanced();
                let mut ui = draw(Check::Loading);
                assert!(shows(&mut ui, &loading), "{tag} {query} {level:?}");
                assert!(shows_header(&mut ui, &header), "{tag} {level:?}");

                let mut ui = draw(Check::Failed {
                    offline: true,
                    cause: "offline",
                });
                assert!(shows(&mut ui, &offline), "{tag} {level:?}");
                // The technical cause stays in Advanced.
                assert_eq!(shows(&mut ui, &why), advanced, "{tag} {level:?}");
                let _ = ui.click(retry.as_str()).unwrap();
                let messages: Vec<Message> = ui.into_messages().collect();
                assert!(
                    matches!(
                        messages.as_slice(),
                        [Message::Catalogue(CatalogueMsg::Retry)]
                    ),
                    "{tag}: {messages:?}"
                );

                let mut ui = draw(Check::Quiet);
                assert!(!shows(&mut ui, &loading), "{tag} {level:?}");
                assert!(!shows(&mut ui, &retry), "{tag} {level:?}");
            }
        }
    }
}

/// With the AUR on, a Basic search lists its apps after every other result,
/// under their header and each with the community badge; with it only seen
/// (`browse`), Basic lists none of them.
#[test]
fn a_basic_search_lists_the_aur_last_with_the_badge_when_it_is_on() {
    use crate::aur::fixture::{archive, entry};
    let community = crate::catalog::community::Community::build(
        crate::aur::archive::read(&archive(&[entry("firepaint", "Paint with fire")])).unwrap(),
        &"en".parse().unwrap(),
    );
    let snapshot = test_fire_snapshot(3).with_community(Some(std::sync::Arc::new(community)));
    let route = Route::Search;
    let list = ListQuery::new(Context::Search);
    for tag in ["en", "fr"] {
        let bench = Bench::new(tag);
        let header = bench.t(keys::SEARCH_COMMUNITY);
        let badge = bench.t(keys::CARD_COMMUNITY);
        for aur_on in [false, true] {
            let mut searched = Searched::of(
                &bench,
                &snapshot,
                "fire",
                &list,
                Level::Basic,
                Open::default(),
            );
            searched.found = search::find_at(&snapshot, "fire", &list, Level::Basic, aur_on);
            let mut ui = Simulator::with_size(
                iced::Settings::default(),
                iced::Size::new(1100.0, 1600.0),
                searched.screen(&bench, &route, &snapshot, "fire"),
            );
            assert_eq!(shows(&mut ui, "firepaint"), aur_on, "{tag} on {aur_on}");
            assert_eq!(shows_header(&mut ui, &header), aur_on, "{tag} on {aur_on}");
            assert_eq!(shows(&mut ui, &badge), aur_on, "{tag} on {aur_on}");
            if aur_on {
                let top =
                    |ui: &mut Simulator<'_, Message>, text: &str| ui.find(text).unwrap().bounds().y;
                let community = top(&mut ui, "firepaint");
                for before in ["Fire 000", "Fire 002", "Fire tool"] {
                    assert!(top(&mut ui, before) < community, "{tag}: {before}");
                }
                assert!(
                    top(&mut ui, &header.to_uppercase()) < community,
                    "{tag}: under its header"
                );
            }
        }
    }
}

/// The page of an app of the AUR's while its catalogue loads says so in
/// plain words, in Basic too; once the check failed, the calm line and
/// « Réessayer », why only in Advanced. Another app the catalog lacks
/// stays « not available ».
#[test]
fn the_page_of_an_aur_app_says_while_the_community_catalogue_loads() {
    use crate::aur::check::Shown as Check;
    use crate::catalog::search::DocId;
    use crate::catalog::PackageKey;
    use crate::ui::browse;
    let snapshot = test_fire_snapshot(1);
    let aur = DocId::Package(PackageKey::Aur {
        name: "foo".parse().unwrap(),
    });
    let other = DocId::App("org.example.Gone".parse().unwrap());
    for tag in ["en", "fr"] {
        let bench = Bench::new(tag);
        for level in [Level::Basic, Level::Advanced] {
            let draw = |id: &DocId, shown: Check| {
                let route = Route::App(id.clone());
                let mut ctx = bench.ctx(&route, LIST_STEP);
                ctx.aur_catalogue = shown;
                let view = browse::app(
                    &ctx,
                    Catalog::Ready(&snapshot),
                    id,
                    &browse::PageLook::new(level),
                );
                let mut ui = Simulator::with_size(
                    iced::Settings::default(),
                    iced::Size::new(1100.0, 1600.0),
                    view,
                );
                [
                    keys::CATALOG_COMMUNITY_LOADING,
                    keys::CATALOG_COMMUNITY_FAILED,
                    keys::CATALOG_COMMUNITY_RETRY,
                    keys::APP_UNAVAILABLE,
                ]
                .map(|key| shows(&mut ui, &bench.t(key)))
            };
            assert_eq!(draw(&aur, Check::Loading), [true, false, false, false]);
            let failed = Check::Failed {
                offline: false,
                cause: "status",
            };
            assert_eq!(draw(&aur, failed), [false, true, true, false]);
            assert_eq!(draw(&aur, Check::Quiet), [false, false, false, true]);
            assert_eq!(draw(&other, Check::Loading), [false, false, false, true]);
            let route = Route::App(aur.clone());
            let mut ctx = bench.ctx(&route, LIST_STEP);
            ctx.aur_catalogue = failed;
            let mut ui = Simulator::with_size(
                iced::Settings::default(),
                iced::Size::new(1100.0, 1600.0),
                browse::app(
                    &ctx,
                    Catalog::Ready(&snapshot),
                    &aur,
                    &browse::PageLook::new(level),
                ),
            );
            let why = bench.i18n.t_with(
                keys::CATALOG_COMMUNITY_ADVANCED_CAUSE,
                &[("cause", "status")],
            );
            assert_eq!(shows(&mut ui, &why), level.is_advanced(), "{tag} {level:?}");
        }
    }
}

/// Two apps called « Agenda » are told apart by their package on every card
/// of a category, in each of its layouts, and in the results of a search.
mod package_line {
    use super::*;
    use crate::ui::test_agenda_snapshot;

    const PACKAGES: [&str; 2] = ["gnome-agenda", "maui-agenda"];

    #[test]
    fn a_category_names_each_package_under_its_app_in_every_card_layout() {
        let snapshot = test_agenda_snapshot();
        let bench = Bench::new("en");
        let route = Route::Category(Category::Office);
        let ctx = bench.ctx(&route, LIST_STEP);
        for cards in [Cards::Feature, Cards::Tile, Cards::Row] {
            let mut listed = Listed::new(&bench, &snapshot, Category::Office);
            listed.cards = cards;
            let mut ui = iced_test::simulator(categories::page(
                &ctx,
                Catalog::Ready(&snapshot),
                Category::Office,
                listed.look(),
            ));
            for package in PACKAGES.into_iter().chain(["calendar"]) {
                assert!(shows(&mut ui, package), "{cards:?}: {package}");
            }
            assert!(!shows(&mut ui, "org.gnome.Agenda"), "{cards:?}");
        }
    }

    #[test]
    fn a_search_names_each_package_under_its_app_in_rows_and_in_tiles() {
        let snapshot = test_agenda_snapshot();
        let bench = Bench::new("en");
        let route = Route::Search;
        let ctx = bench.ctx(&route, LIST_STEP);
        let list = ListQuery::new(Context::Search);
        for layout in [search::Layout::Rows, search::Layout::Tiles] {
            let searched = Searched::of(
                &bench,
                &snapshot,
                "agenda",
                &list,
                Level::Basic,
                Open::default(),
            );
            let look = search::PageLook {
                layout,
                ..searched.look()
            };
            let mut ui = iced_test::simulator(search::view(
                &ctx,
                Catalog::Ready(&snapshot),
                "agenda",
                &searched.found,
                false,
                look,
            ));
            for package in PACKAGES {
                assert!(shows(&mut ui, package), "{layout:?}: {package}");
            }
        }
    }

    #[test]
    fn the_package_is_shown_in_basic_as_in_advanced() {
        let snapshot = test_agenda_snapshot();
        let bench = Bench::new("fr");
        let route = Route::Category(Category::Office);
        let ctx = bench.ctx(&route, LIST_STEP);
        for level in [Level::Basic, Level::Advanced] {
            let query = ListQuery::new(Context::Category);
            let listed = Listed::with(&bench, &snapshot, Category::Office, query, level);
            let mut ui = iced_test::simulator(categories::page(
                &ctx,
                Catalog::Ready(&snapshot),
                Category::Office,
                listed.look(),
            ));
            for package in PACKAGES {
                assert!(shows(&mut ui, package), "{level:?}: {package}");
            }
        }
    }
}

/// The Updates screen with the system up to date and two community apps
/// installed by hand: a line says how many wait on their own rows. While a
/// queue runs (one row's update) its line is at the top instead and that
/// one is not drawn.
#[test]
fn the_updates_screen_points_to_the_hand_installed_rows_unless_a_queue_runs() {
    use crate::backend::types::{AvailableUpdate, Origin, PackageKind};
    use crate::ident::SourceId;
    use crate::sources::updates::community::CommunityLine;
    use crate::ui::page::AurInstall;
    use crate::ui::updates::queue::{Queue, Scope, Stage};
    use crate::ui::updates::{self, Listed, PageLook, Pending};
    use std::collections::VecDeque;
    use std::sync::Arc;

    let line = |name: &str| CommunityLine {
        update: AvailableUpdate {
            name: name.parse().unwrap(),
            source: SourceId::Aur,
            from: "1.0-1".into(),
            to: "1.1-1".into(),
            kind: PackageKind::Unknown,
            origin: Origin::Local,
        },
        provenance: crate::sources::updates::community::Provenance::of_store(false),
        local_base: None,
        install_date: None,
    };
    let listed = Listed::Read(Arc::new(Pending {
        community: vec![line("zqxpaint"), line("zqxtool")],
        ..Pending::default()
    }));
    let queue = Queue {
        scope: Scope::One("zqxpaint".parse().unwrap()),
        stage: Stage::AwaitList { behind: None },
        waiting: VecDeque::new(),
        total: 1,
        updated: Vec::new(),
        stop_asked: false,
        excluded: Vec::new(),
    };
    let bench = Bench::new("en");
    let snapshot = super::test_snapshot("en");
    let route = Route::Updates;
    let mut ctx = bench.ctx(&route, 50);
    ctx.updates = &listed;
    ctx.aur_install = AurInstall::On;
    let look = PageLook {
        level: Level::Basic,
        unfolded: false,
    };
    let pointer = bench.i18n.t_count(keys::UPDATES_COMMUNITY_POINTER, 2);
    let screen = |queue: Option<&Queue>| {
        let view = updates::view(
            &ctx,
            Catalog::Ready(&snapshot),
            &listed,
            &NO_FLATPAK,
            queue,
            look,
        );
        let mut ui = Simulator::with_size(
            iced::Settings::default(),
            iced::Size::new(1200.0, 900.0),
            view,
        );
        (
            shows(&mut ui, &pointer),
            shows_header(&mut ui, &bench.t(keys::UPDATES_GROUP_COMMUNITY)),
        )
    };
    assert_eq!(screen(None), (true, true), "nothing runs");
    assert_eq!(screen(Some(&queue)), (false, true), "a queue runs");
}

/// The Updates screen's rows installed outside the store, in both
/// languages: the one the group takes says its author may have changed; the
/// one it leaves out says so too, then why, in a few words.
#[test]
fn the_updates_screen_says_why_the_group_leaves_a_row_out() {
    use crate::backend::types::{AvailableUpdate, Origin, PackageKind};
    use crate::ident::SourceId;
    use crate::sources::updates::community::{CommunityLine, Exclusion, Provenance};
    use crate::ui::page::AurInstall;
    use crate::ui::updates::{self, model, Listed, PageLook, Pending};
    use std::sync::Arc;

    let line = |name: &str, provenance: Provenance| CommunityLine {
        update: AvailableUpdate {
            name: name.parse().unwrap(),
            source: SourceId::Aur,
            from: "1.0-1".into(),
            to: "1.1-1".into(),
            kind: PackageKind::Unknown,
            origin: Origin::Local,
        },
        provenance,
        local_base: Some(name.parse().unwrap()),
        install_date: Some(1_000),
    };
    let taken = line("zqxpaint", Provenance::Elsewhere);
    let left = line("zqxtool", Provenance::Excluded(Exclusion::Recreated));
    let listed = Listed::Read(Arc::new(Pending {
        community: vec![taken.clone(), left.clone()],
        ..Pending::default()
    }));
    for lang in ["fr", "en"] {
        let bench = Bench::new(lang);
        let snapshot = super::test_snapshot(lang);
        let route = Route::Updates;
        let mut ctx = bench.ctx(&route, 50);
        ctx.updates = &listed;
        ctx.aur_install = AurInstall::On;
        ctx.include_apps = true;
        let look = PageLook {
            level: Level::Basic,
            unfolded: false,
        };
        let view = updates::view(
            &ctx,
            Catalog::Ready(&snapshot),
            &listed,
            &NO_FLATPAK,
            None,
            look,
        );
        let mut ui = Simulator::with_size(
            iced::Settings::default(),
            iced::Size::new(1200.0, 900.0),
            view,
        );
        for row in [&taken, &left] {
            let note = model::community_row_note(row, &bench.i18n, AurInstall::On)
                .expect("a row outside the store has its note");
            assert!(shows(&mut ui, &note), "{lang}: {note}");
        }
        let why = model::skipped_text(Exclusion::Recreated, &bench.i18n);
        let note = model::community_row_note(&left, &bench.i18n, AurInstall::On).unwrap();
        assert!(note.contains(&why), "{lang}: {note}");
    }
}

/// While what waits cannot be told, the Updates screen says so and, when
/// the source offers the update, « Mettre à jour le système » under it; it
/// never says the computer is up to date, and a list read with nothing
/// waiting has no such button.
#[test]
fn an_unknown_updates_list_still_offers_the_system_update() {
    use crate::ui::updates::{self, Listed, PageLook, Pending};
    use std::sync::Arc;

    let bench = Bench::new("en");
    let snapshot = super::test_snapshot("en");
    let route = Route::Updates;
    let look = PageLook {
        level: Level::Basic,
        unfolded: false,
    };
    let unknown = bench.t(keys::UPDATES_UNKNOWN);
    let button = bench.t(keys::UPDATES_SYSTEM);
    let empty = bench.t(keys::UPDATES_EMPTY);
    let screen = |listed: &Listed, can_update: bool| {
        let ctx = Ctx {
            can_update,
            updates: listed,
            ..bench.ctx(&route, 50)
        };
        let view = updates::view(
            &ctx,
            Catalog::Ready(&snapshot),
            listed,
            &NO_FLATPAK,
            None,
            look,
        );
        let mut ui = Simulator::with_size(
            iced::Settings::default(),
            iced::Size::new(1200.0, 900.0),
            view,
        );
        (
            shows(&mut ui, &unknown),
            shows(&mut ui, &button),
            shows(&mut ui, &empty),
        )
    };
    assert_eq!(screen(&Listed::Unknown, true), (true, true, false));
    assert_eq!(screen(&Listed::Unknown, false), (true, false, false));
    let read = Listed::Read(Arc::new(Pending::default()));
    assert_eq!(screen(&read, true), (false, false, true));
}

/// The community apps' queue is a top button, beside « Tout mettre à jour »
/// and « Mettre à jour le système », no longer in the group's header: with
/// the system behind it is drawn above the header, greyed, with why under
/// it; while a queue runs (the top's buttons give way to its line) the
/// label is nowhere, so the header has none.
#[test]
fn the_updates_screen_puts_the_community_queue_at_the_top_not_in_the_header() {
    use crate::backend::types::{AvailableUpdate, Origin, PackageKind};
    use crate::ident::SourceId;
    use crate::sources::updates::community::CommunityLine;
    use crate::ui::page::AurInstall;
    use crate::ui::updates::queue::{Queue, Scope, Stage};
    use crate::ui::updates::{self, Listed, PageLook, Pending};
    use std::collections::VecDeque;
    use std::sync::Arc;

    let update = |name: &str, source, origin| AvailableUpdate {
        name: name.parse().unwrap(),
        source,
        from: "1.0-1".into(),
        to: "1.1-1".into(),
        kind: PackageKind::Unknown,
        origin,
    };
    let line = |name: &str, from_store| CommunityLine {
        update: update(name, SourceId::Aur, Origin::Local),
        provenance: crate::sources::updates::community::Provenance::of_store(from_store),
        local_base: None,
        install_date: None,
    };
    let listed = Listed::Read(Arc::new(Pending {
        system: vec![update(
            "zqxlib",
            SourceId::Pacman,
            Origin::Repo("extra".parse().unwrap()),
        )],
        community: vec![line("zqxpaint", true), line("zqxhand", false)],
        ..Pending::default()
    }));
    let queue = Queue {
        scope: Scope::Everything,
        stage: Stage::AwaitList { behind: None },
        waiting: VecDeque::new(),
        total: 1,
        updated: Vec::new(),
        stop_asked: false,
        excluded: Vec::new(),
    };
    let bench = Bench::new("en");
    let snapshot = super::test_snapshot("en");
    let route = Route::Updates;
    let mut ctx = bench.ctx(&route, 50);
    ctx.updates = &listed;
    ctx.aur_install = AurInstall::On;
    let look = PageLook {
        level: Level::Basic,
        unfolded: false,
    };
    let label = bench.t(keys::UPDATES_COMMUNITY_ALL);
    let why = bench.t(keys::UPDATES_COMMUNITY_SYSTEM_FIRST);
    let header = bench.t(keys::UPDATES_GROUP_COMMUNITY).to_uppercase();
    let view = |queue| {
        updates::view(
            &ctx,
            Catalog::Ready(&snapshot),
            &listed,
            &NO_FLATPAK,
            queue,
            look,
        )
    };
    let size = iced::Size::new(1200.0, 900.0);
    let top = |ui: &mut Simulator<'_, Message>, text: &str| {
        ui.find(text)
            .unwrap_or_else(|_| panic!("{text:?} is on the screen"))
            .bounds()
            .y
    };
    let mut ui = Simulator::with_size(iced::Settings::default(), size, view(None));
    for other in [keys::UPDATES_ALL, keys::UPDATES_SYSTEM] {
        assert!(shows(&mut ui, &bench.t(other)), "{other:?}");
    }
    let header_y = top(&mut ui, &header);
    assert!(
        top(&mut ui, &label) < header_y,
        "the button is above the group"
    );
    // The first reason drawn is the top button's, above the group's rows.
    assert!(top(&mut ui, &why) < header_y, "the greyed button says why");
    let mut ui = Simulator::with_size(iced::Settings::default(), size, view(Some(&queue)));
    assert!(shows_header(
        &mut ui,
        &bench.t(keys::UPDATES_GROUP_COMMUNITY)
    ));
    assert!(!shows(&mut ui, &label), "no button in the group's header");
}

/// Where the top of the Updates screen puts one button and what is under
/// it: the bounds of its label, of the reason a greyed button gives and of
/// the note saying what it covers.
struct TopBlock {
    label: iced::Rectangle,
    reason: Option<iced::Rectangle>,
    note: iced::Rectangle,
}

impl TopBlock {
    /// Every text of the block.
    fn rects(&self) -> Vec<iced::Rectangle> {
        let mut rects = vec![self.label, self.note];
        rects.extend(self.reason);
        rects
    }
}

/// The top of the Updates screen with the system behind and community apps
/// the store installed (« Tout mettre à jour », « Mettre à jour le
/// système » and « Mettre à jour les apps de la communauté », greyed with
/// why), laid out in a body `width` px wide: one [`TopBlock`] per button,
/// in order. Each text is found by its words, so the bounds are the ones the
/// layout gave the text widgets.
fn updates_top(bench: &Bench, snapshot: &Snapshot, width: f32) -> Vec<TopBlock> {
    use crate::sources::updates::community::Provenance;

    updates_top_of(
        bench,
        snapshot,
        width,
        &[
            ("zqxpaint", Provenance::Store),
            ("zqxhand", Provenance::of_store(false)),
        ],
    )
}

/// [`updates_top`] over these community apps (a name and where each comes
/// from).
fn updates_top_of(
    bench: &Bench,
    snapshot: &Snapshot,
    width: f32,
    community: &[(&str, crate::sources::updates::community::Provenance)],
) -> Vec<TopBlock> {
    use crate::backend::types::{AvailableUpdate, Origin, PackageKind};
    use crate::ident::SourceId;
    use crate::sources::updates::community::CommunityLine;
    use crate::ui::page::AurInstall;
    use crate::ui::updates::{self, Allowed, Choice, Listed, PageLook, Pending};
    use std::sync::Arc;

    let update = |name: &str, source, origin| AvailableUpdate {
        name: name.parse().unwrap(),
        source,
        from: "1.0-1".into(),
        to: "1.1-1".into(),
        kind: PackageKind::Unknown,
        origin,
    };
    let line = |name: &str, provenance| CommunityLine {
        update: update(name, SourceId::Aur, Origin::Local),
        provenance,
        local_base: None,
        install_date: None,
    };
    let pending = Arc::new(Pending {
        system: vec![update(
            "zqxlib",
            SourceId::Pacman,
            Origin::Repo("extra".parse().unwrap()),
        )],
        community: community
            .iter()
            .map(|(name, provenance)| line(name, *provenance))
            .collect(),
        ..Pending::default()
    });
    let listed = Listed::Read(Arc::clone(&pending));
    let route = Route::Updates;
    let mut ctx = bench.ctx(&route, 50);
    ctx.updates = &listed;
    ctx.aur_install = AurInstall::On;
    let shown = updates::buttons(
        &pending,
        Allowed {
            can_update: ctx.can_update,
            aur: ctx.aur_install,
            include_apps: ctx.include_apps,
        },
    )
    .shown;
    assert_eq!(
        shown.iter().map(|button| button.choice).collect::<Vec<_>>(),
        [Choice::Everything, Choice::System, Choice::Community],
        "the top this fixture draws"
    );
    let look = PageLook {
        level: Level::Basic,
        unfolded: false,
    };
    let view = updates::view(
        &ctx,
        Catalog::Ready(snapshot),
        &listed,
        &NO_FLATPAK,
        None,
        look,
    );
    // Tall enough for the whole screen: only the width is under test. The
    // widths are the app's own, in DM Sans (which the app loads at start),
    // loaded once, not those of whatever sans-serif the machine has.
    static FONTS_LOADED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    let fonts = if FONTS_LOADED.swap(true, std::sync::atomic::Ordering::SeqCst) {
        Vec::new()
    } else {
        hyprnux_ui::fonts::EMBEDDED
            .iter()
            .map(|face| std::borrow::Cow::Borrowed(*face))
            .collect()
    };
    let mut ui = Simulator::with_size(
        iced::Settings {
            fonts,
            ..iced::Settings::default()
        },
        iced::Size::new(width, 2400.0),
        view,
    );
    let mut bounds = |text: &str| {
        ui.find(text)
            .unwrap_or_else(|_| panic!("{text:?} is on the screen at {width} px"))
            .bounds()
    };
    let mut top = Vec::new();
    for button in &shown {
        top.push(TopBlock {
            label: bounds(&bench.t(button.label)),
            reason: button.blocked.map(|why| bounds(&bench.t(why))),
            note: bounds(&button.note_text(&bench.i18n)),
        });
    }
    top
}

/// The top of the Updates screen holds in its body at every width: no text
/// out of the window, no button squeezed below its label, no note squeezed
/// to a sliver, each note a few lines at most (the group's one line),
/// nothing on anything, and the buttons side by side when there is room,
/// one under the other when there is not (they used to sit on one line that
/// never wrapped, each note on one line too: the first took the whole width
/// and the others were left a sliver, or pushed out of the window).
///
/// The widths are the body of the smallest window (800 px, `WINDOW_MIN_SIZE`
/// of the app), of the window as it opens (1100 px) and of a wide one
/// (1600 px), each less the sidebar and the two gutters.
#[test]
fn the_updates_top_buttons_wrap_with_their_notes_at_every_width() {
    /// A note narrower than this reads as a column of letters (a dozen
    /// characters a line at caption size): only a text shorter than that
    /// is allowed to be.
    const READABLE: f32 = 120.0;
    /// Wide enough for every text of the top on one line, side by side:
    /// what each button and note measures when nothing squeezes it.
    const NATURAL: f32 = 8000.0;
    let overlap = |a: &iced::Rectangle, b: &iced::Rectangle| {
        a.x < b.x + b.width - 0.5
            && b.x < a.x + a.width - 0.5
            && a.y < b.y + b.height - 0.5
            && b.y < a.y + a.height - 0.5
    };
    for lang in ["fr", "en"] {
        let bench = Bench::new(lang);
        let snapshot = super::test_snapshot(lang);
        let sizing = bench.theme.sizing();
        let body = |window: f32| window - sizing.sidebar_width - 2.0 * sizing.gutter;
        let (narrow, opening, wide) = (body(800.0), body(1100.0), body(1600.0));

        let natural = updates_top(&bench, &snapshot, NATURAL);
        assert_eq!(natural.len(), 3, "{lang}: three buttons");
        assert!(
            natural
                .iter()
                .all(|block| (block.label.y - natural[0].label.y).abs() < 1.0),
            "{lang}: with room, the three buttons share one line"
        );

        for width in [narrow, opening, wide] {
            let top = updates_top(&bench, &snapshot, width);
            assert_eq!(top.len(), 3, "{lang} at {width} px");
            for (i, (block, whole)) in top.iter().zip(&natural).enumerate() {
                let at = format!("{lang} at {width} px, button {i}");
                // Inside the window.
                for rect in block.rects() {
                    assert!(
                        rect.x >= -0.5 && rect.x + rect.width <= width + 0.5,
                        "{at}: a text spans {}..{} of {width}",
                        rect.x,
                        rect.x + rect.width
                    );
                }
                // A button keeps the width of its label.
                assert!(
                    (block.label.width - whole.label.width).abs() < 0.5,
                    "{at}: its label is {} px wide instead of {}",
                    block.label.width,
                    whole.label.width
                );
                // A note wraps to a readable line, not to a sliver.
                assert!(
                    block.note.width >= whole.note.width.min(READABLE) - 0.5,
                    "{at}: its note is {} px wide",
                    block.note.width
                );
                // And it stays under its own button, from its left edge.
                assert!(
                    block.note.y >= block.label.y + block.label.height - 0.5
                        && block.note.x <= block.label.x + 0.5,
                    "{at}: its note is under its button"
                );
            }
            // The notes are a few words: the group's is one line (as high as
            // the reason's, one line of caption), none is more than two.
            let community = &top[2];
            let line = community.reason.expect("greyed with why").height;
            assert!(
                community.note.height < 1.5 * line,
                "{lang} at {width} px: the community note is {} px high",
                community.note.height
            );
            for (i, block) in top.iter().enumerate() {
                assert!(
                    block.note.height < 2.5 * line,
                    "{lang} at {width} px: the note of button {i} is {} px high",
                    block.note.height
                );
            }
            // Nothing on anything.
            let rects: Vec<_> = top
                .iter()
                .enumerate()
                .flat_map(|(i, block)| block.rects().into_iter().map(move |rect| (i, rect)))
                .collect();
            for (at, (i, a)) in rects.iter().enumerate() {
                for (j, b) in &rects[at + 1..] {
                    assert!(
                        !overlap(a, b),
                        "{lang} at {width} px: texts of buttons {i} and {j} overlap: {a:?} {b:?}"
                    );
                }
            }
        }

        // One line when there is room, one under the other when there is not.
        let wide_top = updates_top(&bench, &snapshot, wide);
        assert!(
            wide_top
                .iter()
                .all(|block| (block.label.y - wide_top[0].label.y).abs() < 1.0),
            "{lang} at {wide} px: the three buttons share one line"
        );
        let narrow_top = updates_top(&bench, &snapshot, narrow);
        for pair in narrow_top.windows(2) {
            assert!(
                pair[1].label.y >= pair[0].note.y + pair[0].note.height - 0.5,
                "{lang} at {narrow} px: each button is under the last one's note"
            );
        }
    }
}

/// A single sentence under a top button is ONE line at the smallest window
/// (800 px), in both languages: the queue's note, the group's note and the
/// group's note over apps installed outside the store. Only what stacks on
/// a sentence (the line of what « Tout » leaves out) makes two.
#[test]
fn a_single_note_under_a_top_button_is_one_line_at_the_smallest_window() {
    use crate::sources::updates::community::Provenance;

    for lang in ["fr", "en"] {
        let bench = Bench::new(lang);
        let snapshot = super::test_snapshot(lang);
        let sizing = bench.theme.sizing();
        let body = 800.0 - sizing.sidebar_width - 2.0 * sizing.gutter;
        // The store's own app alone: « Tout » says the queue and nothing
        // else, the group says its own note. With one installed outside the
        // store too, the group's note says so (« Tout » then stacks what it
        // leaves out, two sentences, which is not under test).
        for (community, alone) in [
            (&[("zqxpaint", Provenance::Store)][..], &[0, 2][..]),
            (
                &[
                    ("zqxpaint", Provenance::Store),
                    ("zqxhand", Provenance::Elsewhere),
                ][..],
                &[2][..],
            ),
        ] {
            let top = updates_top_of(&bench, &snapshot, body, community);
            let line = top[2].reason.expect("greyed with why").height;
            for &i in alone {
                let note = &top[i].note;
                assert!(
                    note.height < 1.5 * line,
                    "{lang} with {} apps: the note of button {i} is {} px high for a {line} px line, {} px wide",
                    community.len(),
                    note.height,
                    note.width
                );
            }
        }
    }
}

/// « Mettre à jour le système » gives way while the system's update runs
/// and while an update queue is under way, over a list read and over a
/// list that cannot be told alike: the running action's panel or the
/// queue's line takes its place. Idle, both screens offer it, so the
/// others do not pass for want of the button.
#[test]
fn the_updates_screen_offers_no_system_update_while_one_runs_or_a_queue_is_under_way() {
    use crate::actions::{ActionsState, Subject};
    use crate::backend::traits::{UpdateScope, Updater};
    use crate::backend::types::{AvailableUpdate, CancelToken, Origin, PackageKind};
    use crate::ident::SourceId;
    use crate::planner::action::Intent;
    use crate::planner::test_runner::scripted;
    use crate::ui::updates::queue::{Queue, Scope, Stage};
    use crate::ui::updates::{self, Listed, PageLook, Pending};
    use std::collections::VecDeque;
    use std::sync::Arc;

    let update = |name: &str| AvailableUpdate {
        name: name.parse().unwrap(),
        source: SourceId::Pacman,
        from: "1.0-1".into(),
        to: "1.1-1".into(),
        kind: PackageKind::Unknown,
        origin: Origin::Repo("extra".parse().unwrap()),
    };
    // The source updates a part apart: with apps and the system both
    // waiting, the system's button is drawn beside « Tout mettre à jour ».
    let read = Listed::Read(Arc::new(Pending {
        apps: vec![update("zqxapp")],
        system: vec![update("zqxlib")],
        apart: true,
        ..Pending::default()
    }));
    let unknown = Listed::Unknown;
    let queue = Queue {
        scope: Scope::Everything,
        stage: Stage::AwaitList { behind: None },
        waiting: VecDeque::new(),
        total: 1,
        updated: Vec::new(),
        stop_asked: false,
        excluded: Vec::new(),
    };
    // The system's update, enqueued and not over.
    let mut running = crate::actions::tests::Bench::new();
    let plan = running
        .backend
        .plan_update(&UpdateScope::All, &CancelToken::new())
        .unwrap();
    let (runner, _script) = scripted(Arc::clone(&running.backend));
    let subject = Subject {
        origin: crate::actions::Origin::System,
        intent: Intent::Update(UpdateScope::All),
        ..running.subject(crate::actions::tests::vlc())
    };
    let (_id, _effects) = running.actions.enqueue(subject, plan, runner).unwrap();
    assert!(running
        .actions
        .of_system()
        .is_some_and(|shown| !shown.action.state().is_final()));
    let idle = ActionsState::default();
    assert!(idle.of_system().is_none());

    let bench = Bench::new("en");
    let snapshot = super::test_snapshot("en");
    let route = Route::Updates;
    let look = PageLook {
        level: Level::Basic,
        unfolded: false,
    };
    let button = bench.t(keys::UPDATES_SYSTEM);
    let offered = |listed: &Listed, actions: &ActionsState, queue: Option<&Queue>| {
        let ctx = Ctx {
            updates: listed,
            actions,
            ..bench.ctx(&route, 50)
        };
        let view = updates::view(
            &ctx,
            Catalog::Ready(&snapshot),
            listed,
            &NO_FLATPAK,
            queue,
            look,
        );
        let mut ui = Simulator::with_size(
            iced::Settings::default(),
            iced::Size::new(1200.0, 900.0),
            view,
        );
        shows(&mut ui, &button)
    };
    for (listed, which) in [(&read, "a list read"), (&unknown, "an unknown list")] {
        assert!(offered(listed, &idle, None), "{which}: idle offers it");
        assert!(
            !offered(listed, &running.actions, None),
            "{which}: not while the system's update runs"
        );
        assert!(
            !offered(listed, &idle, Some(&queue)),
            "{which}: not while a queue is under way"
        );
    }
}

/// The Updates screen over `pending`, at Basic or Advanced, in `lang`:
/// whether each of `texts` shows, and each group header of `headers`.
fn updates_screen_shows(
    lang: &str,
    pending: crate::ui::updates::Pending,
    level: Level,
    texts: &[&str],
    headers: &[&str],
) -> (Vec<bool>, Vec<bool>) {
    use crate::ui::updates::{self, Listed, PageLook};
    use std::sync::Arc;

    let listed = Listed::Read(Arc::new(pending));
    let bench = Bench::new(lang);
    let snapshot = super::test_snapshot(lang);
    let route = Route::Updates;
    let mut ctx = bench.ctx(&route, 50);
    ctx.updates = &listed;
    let look = PageLook {
        level,
        unfolded: false,
    };
    let view = updates::view(
        &ctx,
        Catalog::Ready(&snapshot),
        &listed,
        &NO_FLATPAK,
        None,
        look,
    );
    let mut ui = Simulator::with_size(
        iced::Settings::default(),
        iced::Size::new(1200.0, 2400.0),
        view,
    );
    (
        texts.iter().map(|text| shows(&mut ui, text)).collect(),
        headers
            .iter()
            .map(|text| shows_header(&mut ui, text))
            .collect(),
    )
}

/// One system update and, with `flatpak`, the person's Flatpak apps as
/// their read left them.
fn system_and_flatpak(flatpak: crate::ui::updates::FlatpakListed) -> crate::ui::updates::Pending {
    use crate::backend::types::{AvailableUpdate, Origin, PackageKind};
    use crate::ident::SourceId;

    crate::ui::updates::Pending {
        system: vec![AvailableUpdate {
            name: "zqxlib".parse().unwrap(),
            source: SourceId::Pacman,
            from: "1.0-1".into(),
            to: "1.1-1".into(),
            kind: PackageKind::Unknown,
            origin: Origin::Repo("extra".parse().unwrap()),
        }],
        flatpak,
        ..crate::ui::updates::Pending::default()
    }
}

fn flatpak_maps() -> crate::backend::types::AvailableUpdate {
    use crate::backend::types::{AvailableUpdate, Origin, PackageKind};
    use crate::ident::SourceId;

    AvailableUpdate {
        name: "org.gnome.Maps".parse().unwrap(),
        source: SourceId::Flatpak,
        from: "47.1".into(),
        to: "89abcdef0123".into(),
        kind: PackageKind::App,
        origin: Origin::None,
    }
}

/// (a) The person's Flatpak apps that wait are listed on the Updates
/// screen, in their own group beside the system's, each saying its update
/// is ready, in both languages; Advanced adds its two versions. Fails while
/// the screen draws nothing of them.
#[test]
fn the_updates_screen_lists_the_flatpak_apps_beside_the_system() {
    use crate::ui::updates::FlatpakListed;

    for lang in ["fr", "en"] {
        let i18n = I18n::builtin_for(lang);
        let pending = system_and_flatpak(FlatpakListed::Read(vec![flatpak_maps()]));
        let group = i18n.t(keys::UPDATES_GROUP_FLATPAK);
        let ready = i18n.t(keys::UPDATES_FLATPAK_READY);
        let system = i18n.t(keys::UPDATES_GROUP_SYSTEM);
        let (texts, headers) = updates_screen_shows(
            lang,
            pending.clone(),
            Level::Basic,
            &["org.gnome.Maps", &ready, &i18n.t(keys::UPDATES_ALL)],
            &[&group, &system],
        );
        assert_eq!(texts, [true, true, true], "{lang}");
        assert_eq!(headers, [true, true], "{lang}");
        let (texts, _) = updates_screen_shows(
            lang,
            pending,
            Level::Advanced,
            &["47.1 → 89abcdef0123"],
            &[],
        );
        assert_eq!(texts, [true], "{lang}: Advanced shows the versions");
    }
}

/// (c) A Flatpak that could not say what waits: its group is one plain
/// line saying so, and the system's group and button stay. Fails if the
/// screen says nothing of it, or loses the system's updates.
#[test]
fn the_updates_screen_says_a_flatpak_list_unread_and_keeps_the_system() {
    use crate::ui::updates::FlatpakListed;

    for lang in ["fr", "en"] {
        let i18n = I18n::builtin_for(lang);
        let (texts, headers) = updates_screen_shows(
            lang,
            system_and_flatpak(FlatpakListed::Unread),
            Level::Basic,
            &[
                &i18n.t(keys::UPDATES_FLATPAK_UNREAD),
                &i18n.t(keys::UPDATES_ALL),
                &i18n.t(keys::UPDATES_EMPTY),
            ],
            &[
                &i18n.t(keys::UPDATES_GROUP_FLATPAK),
                &i18n.t(keys::UPDATES_GROUP_SYSTEM),
            ],
        );
        assert_eq!(texts, [true, true, false], "{lang}");
        assert_eq!(headers, [true, true], "{lang}");
    }
}

/// (d) Without Flatpak the screen has no Flatpak group and says nothing of
/// it: the system's list as before; the group comes with a Flatpak app
/// waiting only. Fails if the group shows without one, or never shows.
#[test]
fn without_flatpak_the_updates_screen_says_nothing_of_it() {
    use crate::ui::updates::FlatpakListed;

    for lang in ["fr", "en"] {
        let i18n = I18n::builtin_for(lang);
        let (_, control) = updates_screen_shows(
            lang,
            system_and_flatpak(FlatpakListed::Read(vec![flatpak_maps()])),
            Level::Basic,
            &[],
            &[&i18n.t(keys::UPDATES_GROUP_FLATPAK)],
        );
        assert_eq!(control, [true], "{lang}: the control, one app waiting");
        for flatpak in [FlatpakListed::None, FlatpakListed::Read(Vec::new())] {
            let (texts, headers) = updates_screen_shows(
                lang,
                system_and_flatpak(flatpak),
                Level::Basic,
                &[&i18n.t(keys::UPDATES_FLATPAK_UNREAD)],
                &[
                    &i18n.t(keys::UPDATES_GROUP_FLATPAK),
                    &i18n.t(keys::UPDATES_GROUP_SYSTEM),
                ],
            );
            assert_eq!(texts, [false], "{lang}");
            assert_eq!(headers, [false, true], "{lang}");
        }
    }
}
