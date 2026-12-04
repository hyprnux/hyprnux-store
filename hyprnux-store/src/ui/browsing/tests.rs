use super::*;
use crate::catalog::categories::Category;
use crate::catalog::listing::Sort;
use crate::catalog::snapshot::Snapshot;
use crate::ui::history::QaPage;
use crate::ui::{test_category_snapshot, test_fire_snapshot};

fn app(id: &str) -> ItemId {
    crate::catalog::search::DocId::App(id.parse().unwrap())
}

fn browsing() -> Browsing {
    Browsing::new(History::new(Route::Discover))
}

fn ready(snapshot: &Snapshot) -> Catalog<'_> {
    Catalog::Ready(snapshot)
}

#[test]
fn a_new_screen_starts_at_the_top_and_remembers_where_the_old_one_was() {
    let snapshot = test_fire_snapshot(1);
    let mut browsing = browsing();
    browsing.make_move(Move::To(Route::Installed, None), 420.0, ready(&snapshot));
    assert_eq!(*browsing.route(), Route::Installed);
    assert_eq!(
        browsing.take_restore(),
        Some(Restore {
            scroll_y: 0.0,
            focus: None,
            blur: false,
        })
    );
    // Back puts Discover back where it was left.
    browsing.make_move(Move::Back, 77.0, ready(&snapshot));
    assert_eq!(*browsing.route(), Route::Discover);
    assert_eq!(
        browsing.take_restore(),
        Some(Restore {
            scroll_y: 420.0,
            focus: None,
            blur: false,
        })
    );
    // And Forward gets the scroll Back left on the way out.
    browsing.make_move(Move::Forward, 420.0, ready(&snapshot));
    assert_eq!(browsing.take_restore().unwrap().scroll_y, 77.0);
}

#[test]
fn the_card_used_to_leave_a_page_gets_the_focus_back() {
    let snapshot = test_fire_snapshot(1);
    let id = app("org.example.fire000");
    let mut browsing = browsing();
    browsing.make_move(
        Move::To(Route::App(id.clone()), Some(id.clone())),
        10.0,
        ready(&snapshot),
    );
    browsing.take_restore();
    browsing.make_move(Move::Back, 0.0, ready(&snapshot));
    assert_eq!(browsing.take_restore().unwrap().focus, Some(id));
}

#[test]
fn going_where_one_already_is_changes_nothing() {
    let snapshot = test_fire_snapshot(1);
    let mut browsing = browsing();
    browsing.make_move(Move::To(Route::Discover, None), 5.0, ready(&snapshot));
    assert!(!browsing.history().can_go_back());
}

#[test]
fn back_and_forward_do_nothing_at_the_ends() {
    let browsing = browsing();
    assert!(!browsing.can(&Move::Back));
    assert!(!browsing.can(&Move::Forward));
    assert!(browsing.can(&Move::To(Route::Installed, None)));
}

#[test]
fn a_parent_reached_from_its_child_is_a_step_back_else_a_visit() {
    let snapshot = test_fire_snapshot(1);
    let mut browsing = browsing();
    browsing.make_move(Move::To(Route::Installed, None), 0.0, ready(&snapshot));
    browsing.make_move(Move::To(Route::System, None), 300.0, ready(&snapshot));
    browsing.make_move(Move::BackTo(Route::Installed), 0.0, ready(&snapshot));
    assert_eq!(*browsing.route(), Route::Installed);
    assert!(
        browsing.history().can_go_forward(),
        "a step back, not a push"
    );
    // From a page that did not come from the parent: a visit.
    let mut fresh = Browsing::new(History::new(Route::System));
    fresh.make_move(Move::BackTo(Route::Installed), 0.0, ready(&snapshot));
    assert_eq!(*fresh.route(), Route::Installed);
    assert!(fresh.history().can_go_back());
    assert!(!fresh.history().can_go_forward());
}

#[test]
fn typing_opens_one_search_and_the_next_letters_stay_in_it() {
    let snapshot = test_fire_snapshot(3);
    let mut browsing = browsing();
    let step = browsing.search_changed("f".into(), ready(&snapshot));
    assert_eq!(step, SearchStep::Open(Move::Search("f".into())));
    assert_eq!(browsing.search_text(), "f", "the field shows it at once");
    browsing.make_move(Move::Search("f".into()), 90.0, ready(&snapshot));
    assert_eq!(*browsing.route(), Route::Search);
    for text in ["fi", "fire"] {
        assert_eq!(
            browsing.search_changed(text.into(), ready(&snapshot)),
            SearchStep::Done
        );
    }
    assert_eq!(browsing.query(), "fire");
    assert_eq!(browsing.found().apps.len(), 3);
    // One Back leaves the whole search, to Discover as it was left.
    browsing.make_move(Move::Back, 0.0, ready(&snapshot));
    assert_eq!(*browsing.route(), Route::Discover);
    assert_eq!(browsing.search_text(), "");
    assert_eq!(browsing.take_restore().unwrap().scroll_y, 90.0);
    assert!(browsing.found().is_empty());
}

#[test]
fn clearing_the_search_returns_to_the_screen_it_came_from() {
    let snapshot = test_fire_snapshot(2);
    let mut browsing = browsing();
    browsing.make_move(Move::To(Route::Installed, None), 0.0, ready(&snapshot));
    browsing.make_move(Move::Search("fire".into()), 250.0, ready(&snapshot));
    assert_eq!(*browsing.route(), Route::Search);
    assert_eq!(
        browsing.search_changed(String::new(), ready(&snapshot)),
        SearchStep::Done
    );
    assert_eq!(*browsing.route(), Route::Installed);
    assert_eq!(browsing.search_text(), "");
    assert_eq!(browsing.take_restore().unwrap().scroll_y, 250.0);
    // The search left no entry behind: Back goes to Discover.
    browsing.make_move(Move::Back, 0.0, ready(&snapshot));
    assert_eq!(*browsing.route(), Route::Discover);
}

#[test]
fn a_blank_text_opens_nothing() {
    let snapshot = test_fire_snapshot(1);
    let mut browsing = browsing();
    assert_eq!(
        browsing.search_changed("   ".into(), ready(&snapshot)),
        SearchStep::Done
    );
    assert_eq!(*browsing.route(), Route::Discover);
}

#[test]
fn enter_and_down_reach_the_first_app_else_the_first_tool() {
    let snapshot = test_fire_snapshot(2);
    let mut browsing = browsing();
    assert_eq!(
        browsing.first_result(ready(&snapshot)),
        None,
        "no search yet"
    );
    browsing.make_move(Move::Search("fire".into()), 0.0, ready(&snapshot));
    assert_eq!(
        browsing.first_result(ready(&snapshot)),
        Some(app("org.example.fire000"))
    );
    browsing.search_changed("firetool".into(), ready(&snapshot));
    assert_eq!(
        browsing.first_result(ready(&snapshot)),
        Some(app("org.example.firetool"))
    );
    browsing.search_changed("zzzz".into(), ready(&snapshot));
    assert_eq!(browsing.first_result(ready(&snapshot)), None);
    assert!(browsing.found().is_empty());
}

#[test]
fn a_search_started_by_qa_page_finds_once_the_catalog_is_there() {
    let snapshot = test_fire_snapshot(2);
    let page: QaPage = "search:fire".parse().unwrap();
    let mut browsing = Browsing::new(History::starting_at(&page));
    assert_eq!(browsing.search_text(), "fire");
    assert!(browsing.found().is_empty(), "still building");
    browsing.refresh_found(ready(&snapshot));
    assert_eq!(browsing.found().apps.len(), 2);
    // While the catalog is not there, nothing is found.
    browsing.refresh_found(Catalog::Loading);
    assert!(browsing.found().is_empty());
}

#[test]
fn a_list_grows_by_a_step_on_the_page_it_was_pressed_on() {
    let mut browsing = Browsing::new(History::new(Route::Category(Category::Games)));
    assert_eq!(browsing.limit(), LIST_STEP);
    browsing.show_more(&Route::Category(Category::Games), Catalog::Loading);
    assert_eq!(browsing.limit(), 2 * LIST_STEP);
    browsing.show_more(&Route::Category(Category::Games), Catalog::Loading);
    assert_eq!(browsing.limit(), 3 * LIST_STEP);
    // A press that reaches us after the person left is for a page that is
    // no longer shown.
    browsing.show_more(&Route::Installed, Catalog::Loading);
    assert_eq!(browsing.limit(), 3 * LIST_STEP);
}

#[test]
fn a_list_stays_as_long_as_it_was_left_and_a_new_visit_starts_short() {
    let snapshot = test_fire_snapshot(1);
    let games = Route::Category(Category::Games);
    let mut browsing = browsing();
    browsing.make_move(Move::To(games.clone(), None), 0.0, ready(&snapshot));
    browsing.show_more(&games, ready(&snapshot));
    browsing.show_more(&games, ready(&snapshot));
    assert_eq!(browsing.limit(), 3 * LIST_STEP);
    // Another page has its own list.
    browsing.make_move(Move::To(Route::Installed, None), 900.0, ready(&snapshot));
    assert_eq!(browsing.limit(), LIST_STEP);
    // Back finds the category as long as it was, at the scroll it was left
    // at, which would lie past the end of a shorter list.
    browsing.make_move(Move::Back, 0.0, ready(&snapshot));
    assert_eq!(browsing.limit(), 3 * LIST_STEP);
    assert_eq!(browsing.take_restore().unwrap().scroll_y, 900.0);
    // Forward and Back again keep it too.
    browsing.make_move(Move::Forward, 0.0, ready(&snapshot));
    browsing.make_move(Move::Back, 0.0, ready(&snapshot));
    assert_eq!(browsing.limit(), 3 * LIST_STEP);
    // A new visit to the category starts at one step.
    browsing.make_move(Move::To(Route::Discover, None), 0.0, ready(&snapshot));
    browsing.make_move(Move::To(games, None), 0.0, ready(&snapshot));
    assert_eq!(browsing.limit(), LIST_STEP);
}

#[test]
fn the_folded_results_fold_again_on_a_new_screen() {
    let snapshot = test_fire_snapshot(1);
    let mut browsing = browsing();
    browsing.toggle_more();
    assert!(browsing.more_open());
    browsing.make_move(Move::To(Route::Discover, None), 0.0, ready(&snapshot));
    assert!(!browsing.more_open());
}

#[test]
fn the_card_after_the_cut_takes_the_focus_when_more_is_shown() {
    let snapshot = test_category_snapshot(&[("Network", 450)], 0);
    let internet = Route::Category(Category::Internet);
    let mut browsing = Browsing::new(History::new(internet.clone()));
    browsing.refresh_found(ready(&snapshot));
    let card = |n: usize| {
        let list = &snapshot.by_category[Category::Internet.index()];
        snapshot.items[list[n]].id.clone()
    };
    assert!(!browsing.is_restoring());
    // The 201st: the first card the button revealed.
    browsing.show_more(&internet, ready(&snapshot));
    assert!(browsing.is_restoring(), "a frame is wanted to focus it");
    assert_eq!(browsing.take_after_more(), Some(card(LIST_STEP)));
    assert_eq!(browsing.take_after_more(), None, "once");
    assert!(!browsing.is_restoring());
    // And the 401st on the next press.
    browsing.show_more(&internet, ready(&snapshot));
    assert_eq!(browsing.take_after_more(), Some(card(2 * LIST_STEP)));
}

#[test]
fn nothing_takes_the_focus_for_a_press_that_grew_nothing() {
    let snapshot = test_category_snapshot(&[("Network", 450)], 0);
    let internet = Route::Category(Category::Internet);
    let mut browsing = Browsing::new(History::new(internet));
    // Not the page shown.
    browsing.show_more(&Route::Installed, ready(&snapshot));
    assert_eq!(browsing.take_after_more(), None);
    assert_eq!(browsing.limit(), LIST_STEP);
}

#[test]
fn a_move_drops_the_card_waiting_for_the_focus() {
    let snapshot = test_category_snapshot(&[("Network", 450)], 0);
    let internet = Route::Category(Category::Internet);
    let mut browsing = Browsing::new(History::new(internet.clone()));
    browsing.show_more(&internet, ready(&snapshot));
    browsing.make_move(Move::To(Route::Installed, None), 0.0, ready(&snapshot));
    assert_eq!(browsing.take_after_more(), None);
}

#[test]
fn the_card_to_focus_is_found_on_installed_and_system_lists_too() {
    // Installed apps: 201 installed, the cut at 200.
    let snapshot = test_category_snapshot(&[("Network", 201)], 201);
    let mut browsing = Browsing::new(History::new(Route::Installed));
    browsing.show_more(&Route::Installed, ready(&snapshot));
    let want = snapshot.items[snapshot.installed.apps[LIST_STEP]]
        .id
        .clone();
    assert_eq!(browsing.take_after_more(), Some(want));
    // A list that does not reach the cut has nothing to focus.
    let short = test_category_snapshot(&[("Network", 3)], 3);
    let mut browsing = Browsing::new(History::new(Route::Installed));
    browsing.show_more(&Route::Installed, ready(&short));
    assert_eq!(browsing.take_after_more(), None);
}

/// Two categories of a few apps each, some of them free.
fn licensed_snapshot() -> Snapshot {
    use crate::catalog::license::{License, LicenseKind};
    let mut snapshot = test_category_snapshot(&[("Network", 3), ("Game", 2)], 0);
    for item in &mut snapshot.items {
        if item.name.ends_with("000") {
            item.license = Some(License {
                custom: false,
                text: "GPL-3.0-only".to_string(),
                kind: LicenseKind::Free,
            });
        }
    }
    snapshot
}

fn kept(browsing: &Browsing) -> usize {
    browsing.shown().listing.counts.kept
}

#[test]
fn a_category_starts_a_to_z_with_no_filter() {
    let snapshot = licensed_snapshot();
    let mut browsing = browsing();
    browsing.make_move(
        Move::To(Route::Category(Category::Internet), None),
        0.0,
        ready(&snapshot),
    );
    let list = &browsing.history().current().list;
    assert_eq!(list.sort, Sort::Name);
    assert!(list.filters.is_empty());
    assert_eq!(kept(&browsing), 3);
}

#[test]
fn a_change_of_sort_or_filter_is_kept_by_the_entry_and_the_session_and_scrolls_to_the_top() {
    let snapshot = licensed_snapshot();
    let mut browsing = browsing();
    browsing.make_move(
        Move::To(Route::Category(Category::Internet), None),
        0.0,
        ready(&snapshot),
    );
    browsing.take_restore();
    browsing.refine(&Refine::FreeOnly(true), ready(&snapshot));
    assert_eq!(kept(&browsing), 1);
    assert!(browsing.history().current().list.filters.free_only);
    assert!(browsing.session().filters.free_only);
    assert_eq!(
        browsing.take_restore().unwrap().scroll_y,
        0.0,
        "another list starts at its top"
    );
    // A change that changes nothing asks for nothing.
    browsing.refine(&Refine::FreeOnly(true), ready(&snapshot));
    assert!(browsing.take_restore().is_none());
    // Only a category page has a sort and filters.
    browsing.make_move(Move::To(Route::Installed, None), 0.0, ready(&snapshot));
    browsing.refine(&Refine::Sort(Sort::Updated), ready(&snapshot));
    assert_eq!(browsing.session().sort, Sort::Name);
}

#[test]
fn a_new_visit_to_a_category_uses_the_session_sort_and_filters_whichever_category() {
    let snapshot = licensed_snapshot();
    let mut browsing = browsing();
    browsing.make_move(
        Move::To(Route::Category(Category::Internet), None),
        0.0,
        ready(&snapshot),
    );
    browsing.refine(&Refine::FreeOnly(true), ready(&snapshot));
    browsing.refine(&Refine::Sort(Sort::Updated), ready(&snapshot));
    // Another category, by the sidebar: it starts with the same choices.
    browsing.make_move(
        Move::To(Route::Category(Category::Games), None),
        0.0,
        ready(&snapshot),
    );
    let list = &browsing.history().current().list;
    assert!(list.filters.free_only);
    assert_eq!(list.sort, Sort::Updated);
    assert_eq!(kept(&browsing), 1, "Game 000 is the one free game");
    // And after a visit elsewhere.
    browsing.make_move(Move::To(Route::Discover, None), 0.0, ready(&snapshot));
    browsing.make_move(
        Move::To(Route::Category(Category::Internet), None),
        0.0,
        ready(&snapshot),
    );
    assert!(browsing.history().current().list.filters.free_only);
}

#[test]
fn back_and_forward_bring_back_the_entry_s_own_sort_and_filters_not_the_session_s() {
    let snapshot = licensed_snapshot();
    let mut browsing = browsing();
    browsing.make_move(
        Move::To(Route::Category(Category::Internet), None),
        0.0,
        ready(&snapshot),
    );
    browsing.refine(&Refine::FreeOnly(true), ready(&snapshot));
    // Games inherits the filter, then the person turns it off there.
    browsing.make_move(
        Move::To(Route::Category(Category::Games), None),
        0.0,
        ready(&snapshot),
    );
    browsing.refine(&Refine::FreeOnly(false), ready(&snapshot));
    assert!(browsing.session().filters.is_empty());
    assert_eq!(kept(&browsing), 2);
    // Back: Internet as it was left, filter on, whatever the session says.
    browsing.make_move(Move::Back, 0.0, ready(&snapshot));
    assert!(browsing.history().current().list.filters.free_only);
    assert_eq!(kept(&browsing), 1);
    // Forward: Games as it was left, filter off.
    browsing.make_move(Move::Forward, 0.0, ready(&snapshot));
    assert!(browsing.history().current().list.filters.is_empty());
    assert_eq!(kept(&browsing), 2);
}

#[test]
fn the_list_shown_follows_the_catalog_when_it_is_rebuilt() {
    let snapshot = licensed_snapshot();
    let mut browsing = Browsing::new(History::new(Route::Category(Category::Internet)));
    assert_eq!(kept(&browsing), 0, "no catalog yet");
    browsing.refresh_found(ready(&snapshot));
    assert_eq!(kept(&browsing), 3);
    browsing.refine(&Refine::FreeOnly(true), ready(&snapshot));
    browsing.refresh_found(Catalog::Loading);
    assert_eq!(kept(&browsing), 0);
    browsing.refresh_found(ready(&snapshot));
    assert_eq!(kept(&browsing), 1, "the filter outlives the snapshot");
}

#[test]
fn show_more_focuses_the_first_card_of_the_filtered_list_past_the_cut() {
    // 250 apps, of which every other one is free: the 201st of the whole
    // category is not the 201st of the free ones.
    use crate::catalog::license::{License, LicenseKind};
    let mut snapshot = test_category_snapshot(&[("Network", 450)], 0);
    for (n, item) in snapshot.items.iter_mut().enumerate() {
        if n % 2 == 0 {
            item.license = Some(License {
                custom: false,
                text: "MIT".to_string(),
                kind: LicenseKind::Free,
            });
        }
    }
    let internet = Route::Category(Category::Internet);
    let mut browsing = Browsing::new(History::new(internet.clone()));
    browsing.refresh_found(ready(&snapshot));
    browsing.refine(&Refine::FreeOnly(true), ready(&snapshot));
    assert_eq!(kept(&browsing), 225);
    let expected = {
        let at = browsing.shown().listing.items[LIST_STEP];
        snapshot.items[at].id.clone()
    };
    browsing.show_more(&internet, ready(&snapshot));
    assert_eq!(browsing.take_after_more(), Some(expected));
}

/// A search for « fire » over three apps, `Fire 000` the only free one.
fn fire_with_one_free() -> Snapshot {
    use crate::catalog::license::{License, LicenseKind};
    let mut snapshot = test_fire_snapshot(3);
    for item in &mut snapshot.items {
        if item.name == "Fire 000" {
            item.license = Some(License {
                custom: false,
                text: "MIT".to_string(),
                kind: LicenseKind::Free,
            });
        }
    }
    snapshot
}

fn search_for(browsing: &mut Browsing, text: &str, catalog: Catalog<'_>) {
    match browsing.search_changed(text.to_string(), catalog) {
        SearchStep::Open(movement) => browsing.make_move(movement, 0.0, catalog),
        SearchStep::Done => {}
    }
}

#[test]
fn a_search_starts_by_relevance_with_no_filter_and_lists_what_they_keep() {
    let snapshot = fire_with_one_free();
    let mut browsing = browsing();
    search_for(&mut browsing, "fire", ready(&snapshot));
    let list = &browsing.history().current().list;
    assert_eq!(list.sort, Sort::Relevance);
    assert!(list.filters.is_empty());
    let all = browsing.found().counts.kept;
    assert!(all >= 4);
    browsing.refine(&Refine::FreeOnly(true), ready(&snapshot));
    assert_eq!(browsing.found().counts.kept, 1, "only Fire 000 is free");
    assert_eq!(browsing.found().apps.len(), 1);
    assert_eq!(browsing.basis().counts.kept, 1);
    assert_eq!(browsing.basis().context, Context::Search);
    // The count the filters window shows is over every match.
    assert_eq!(browsing.found().counts.candidates, all);
}

#[test]
fn the_search_has_its_own_session_apart_from_the_categories() {
    let snapshot = fire_with_one_free();
    let catalog = ready(&snapshot);
    let mut browsing = browsing();
    // The categories' choices: free only, most recent first.
    browsing.make_move(
        Move::To(Route::Category(Category::Internet), None),
        0.0,
        catalog,
    );
    browsing.refine(&Refine::FreeOnly(true), catalog);
    browsing.refine(&Refine::Sort(Sort::Updated), catalog);
    // A search opened now does not inherit them.
    search_for(&mut browsing, "fire", catalog);
    let list = &browsing.history().current().list;
    assert_eq!(list.sort, Sort::Relevance);
    assert!(list.filters.is_empty());
    // Its own choices do not reach the categories either.
    browsing.refine(&Refine::Sort(Sort::Name), catalog);
    browsing.refine(&Refine::FreeOnly(true), catalog);
    assert_eq!(browsing.session().sort, Sort::Name);
    browsing.make_move(
        Move::To(Route::Category(Category::Games), None),
        0.0,
        catalog,
    );
    let category = &browsing.history().current().list;
    assert_eq!(category.sort, Sort::Updated, "the categories' own sort");
    assert!(category.filters.free_only);
    // A search opened anew starts with the search session's choices.
    search_for(&mut browsing, "fire", catalog);
    let list = &browsing.history().current().list;
    assert_eq!(list.sort, Sort::Name);
    assert!(list.filters.free_only);
    // Clearing the search keeps the session for the next one.
    search_for(&mut browsing, "", catalog);
    search_for(&mut browsing, "fire", catalog);
    assert!(browsing.history().current().list.filters.free_only);
}

#[test]
fn typing_in_a_search_keeps_its_sort_and_filters() {
    let snapshot = fire_with_one_free();
    let catalog = ready(&snapshot);
    let mut browsing = browsing();
    search_for(&mut browsing, "fir", catalog);
    browsing.refine(&Refine::FreeOnly(true), catalog);
    search_for(&mut browsing, "fire", catalog);
    assert!(browsing.history().current().list.filters.free_only);
    assert_eq!(browsing.found().counts.kept, 1);
}

#[test]
fn back_and_forward_bring_back_the_search_entry_s_own_list_not_the_session_s() {
    let snapshot = fire_with_one_free();
    let catalog = ready(&snapshot);
    let mut browsing = browsing();
    search_for(&mut browsing, "fire", catalog);
    browsing.refine(&Refine::FreeOnly(true), catalog);
    // Leave by a category, then search again: the new search inherits the
    // filter, and the person turns it off there.
    browsing.make_move(
        Move::To(Route::Category(Category::Internet), None),
        0.0,
        catalog,
    );
    search_for(&mut browsing, "fire", catalog);
    assert!(browsing.history().current().list.filters.free_only);
    browsing.refine(&Refine::FreeOnly(false), catalog);
    assert!(browsing.session().filters.is_empty());
    let all = browsing.found().counts.kept;
    // Back twice: the first search, as it was left.
    browsing.make_move(Move::Back, 0.0, catalog);
    browsing.make_move(Move::Back, 0.0, catalog);
    assert_eq!(*browsing.route(), Route::Search);
    assert!(browsing.history().current().list.filters.free_only);
    assert_eq!(browsing.found().counts.kept, 1);
    // Forward twice: the second one, filter off.
    browsing.make_move(Move::Forward, 0.0, catalog);
    browsing.make_move(Move::Forward, 0.0, catalog);
    assert!(browsing.history().current().list.filters.is_empty());
    assert_eq!(browsing.found().counts.kept, all);
}

#[test]
fn the_qa_start_list_goes_to_the_session_of_the_page_the_window_opens_on() {
    let snapshot = fire_with_one_free();
    let catalog = ready(&snapshot);
    let page: QaPage = "search:fire".parse().unwrap();
    let mut browsing = Browsing::new(History::starting_at(&page));
    let mut list = browsing.session().clone();
    assert_eq!(list.sort, Sort::Relevance, "a search's own default");
    list.filters.free_only = true;
    browsing.start_list(list, catalog);
    browsing.refresh_found(catalog);
    assert!(browsing.history().current().list.filters.free_only);
    assert_eq!(browsing.found().counts.kept, 1);
    // The categories' session was not touched.
    browsing.make_move(
        Move::To(Route::Category(Category::Internet), None),
        0.0,
        catalog,
    );
    assert!(browsing.history().current().list.filters.is_empty());
}

#[test]
fn back_from_an_app_page_returns_to_the_list_as_it_was_left_and_refocuses_its_card() {
    let snapshot = licensed_snapshot();
    let id = app("org.example.network000");
    let mut browsing = browsing();
    browsing.make_move(
        Move::To(Route::Category(Category::Internet), None),
        0.0,
        ready(&snapshot),
    );
    browsing.refine(&Refine::FreeOnly(true), ready(&snapshot));
    let before = kept(&browsing);
    // The card is opened from the filtered list, scrolled down.
    browsing.make_move(
        Move::To(Route::App(id.clone()), Some(id.clone())),
        240.0,
        ready(&snapshot),
    );
    assert_eq!(browsing.route(), &Route::App(id.clone()));
    assert!(browsing.history().can_go_back());
    // Another screen's session does not leak into the page the person left.
    browsing.make_move(Move::Back, 0.0, ready(&snapshot));
    assert_eq!(browsing.route(), &Route::Category(Category::Internet));
    assert!(browsing.history().current().list.filters.free_only);
    assert_eq!(kept(&browsing), before);
    let restore = browsing.take_restore().unwrap();
    assert_eq!(restore.scroll_y, 240.0);
    assert_eq!(restore.focus, Some(id.clone()));
    // Forward opens the page again.
    browsing.make_move(Move::Forward, 0.0, ready(&snapshot));
    assert_eq!(browsing.route(), &Route::App(id));
}

#[test]
fn a_page_a_link_opens_has_nothing_focused() {
    let snapshot = test_fire_snapshot(2);
    let first = app("org.example.fire000");
    let second = app("org.example.fire001");
    let mut browsing = browsing();
    browsing.make_move(
        Move::To(Route::App(first.clone()), Some(first.clone())),
        30.0,
        ready(&snapshot),
    );
    browsing.take_restore();
    // A link opens another app's page: at the top, nothing focused, and
    // whatever held the focus (the main button) loses it.
    browsing.make_move(
        Move::Link(Box::new(Move::To(Route::App(second.clone()), None))),
        0.0,
        ready(&snapshot),
    );
    assert_eq!(*browsing.route(), Route::App(second));
    assert_eq!(
        browsing.take_restore(),
        Some(Restore {
            scroll_y: 0.0,
            focus: None,
            blur: true,
        })
    );
    // A link to the page shown is still a blur: Enter presses nothing.
    browsing.make_move(
        Move::Link(Box::new(Move::To(browsing.route().clone(), None))),
        0.0,
        ready(&snapshot),
    );
    assert!(browsing.take_restore().is_some_and(|restore| restore.blur));
    // A move of one's own does not blur.
    browsing.make_move(Move::Back, 0.0, ready(&snapshot));
    assert!(browsing.take_restore().is_some_and(|restore| !restore.blur));
}

#[test]
fn a_search_a_link_opens_has_nothing_focused() {
    let snapshot = test_fire_snapshot(2);
    let mut browsing = browsing();
    let step = browsing.search_link("fire".into(), ready(&snapshot));
    let SearchStep::Open(movement) = step else {
        panic!("a search opens")
    };
    assert!(matches!(movement, Move::Link(_)));
    browsing.make_move(movement, 0.0, ready(&snapshot));
    assert_eq!(*browsing.route(), Route::Search);
    assert!(browsing.take_restore().is_some_and(|restore| restore.blur));
    // Shown already: changed in place, still blurred.
    assert!(matches!(
        browsing.search_link("fire0".into(), ready(&snapshot)),
        SearchStep::Done
    ));
    assert_eq!(browsing.query(), "fire0");
    assert!(browsing.take_restore().is_some_and(|restore| restore.blur));
    // A blank search away from the search opens nothing.
    let mut fresh = self::browsing();
    assert!(matches!(
        fresh.search_link("  ".into(), ready(&snapshot)),
        SearchStep::Done
    ));
    assert_eq!(*fresh.route(), Route::Discover);
}

/// No confirmation or transaction exists yet: the one choice that names an
/// app is « Une autre source ». Its target is the page that drew it, never
/// the page a link opened before the click was handled.
#[test]
fn a_link_never_changes_the_app_a_choice_was_made_on() {
    let snapshot = test_fire_snapshot(2);
    let first = app("org.example.fire000");
    let second = app("org.example.fire001");
    let mut browsing = browsing();
    browsing.make_move(
        Move::To(Route::App(first.clone()), None),
        0.0,
        ready(&snapshot),
    );
    // The click on the first page's choice is drawn, then a link opens the
    // second page before the click is handled.
    let source = SourceId::ALL[1];
    browsing.make_move(
        Move::Link(Box::new(Move::To(Route::App(second.clone()), None))),
        0.0,
        ready(&snapshot),
    );
    browsing.pick_offer(first.clone(), source);
    assert_eq!(browsing.offer_for(&first, ready(&snapshot)), Some(source));
    assert_eq!(
        browsing.offer_for(&second, ready(&snapshot)),
        None,
        "the link's page is untouched"
    );
}

/// The page opened by an alias is the page of the card it names: the choice
/// made on it is the card's.
#[test]
fn an_offer_picked_on_a_page_opened_by_alias_sticks() {
    let snapshot = crate::ui::test_snapshot_of(
        "<component type=\"desktop-application\"><id>birdfont.desktop</id>\
         <name>Birdfont</name><pkgname>birdfont</pkgname>\
         <launchable type=\"desktop-id\">birdfont.desktop</launchable></component>\
         <component><id>org.birdfont.birdfont</id><name>birdfont</name>\
         <pkgname>birdfont</pkgname>\
         <launchable type=\"desktop-id\">birdfont.desktop</launchable></component>",
        &[("birdfont".to_string(), false)],
    );
    let alias = app("org.birdfont.birdfont");
    let canonical = app("birdfont.desktop");
    let mut browsing = browsing();
    browsing.make_move(
        Move::To(Route::App(alias.clone()), None),
        0.0,
        ready(&snapshot),
    );
    // The page draws its choice with the card's id.
    let source = SourceId::ALL[1];
    browsing.pick_offer(canonical.clone(), source);
    assert_eq!(browsing.offer_for(&alias, ready(&snapshot)), Some(source));
    assert_eq!(
        browsing.offer_for(&canonical, ready(&snapshot)),
        Some(source)
    );
}

#[test]
fn in_advanced_enter_reaches_an_app_of_the_aur_when_it_is_all_there_is() {
    let snapshot = test_fire_snapshot(2)
        .with_community(Some(std::sync::Arc::new(crate::aur::fixture::community())));
    let mut basic = browsing();
    basic.make_move(Move::Search("aurpaint".into()), 0.0, ready(&snapshot));
    assert_eq!(basic.first_result(ready(&snapshot)), None);
    let mut advanced = browsing();
    advanced.set_level(crate::ui::level::Level::Advanced);
    advanced.make_move(Move::Search("aurpaint".into()), 0.0, ready(&snapshot));
    let id = advanced.first_result(ready(&snapshot)).unwrap();
    assert!(snapshot.item(&id).is_some_and(|item| item.is_community()));
    // A catalog result still comes first.
    advanced.search_changed("fire".into(), ready(&snapshot));
    assert_eq!(
        advanced.first_result(ready(&snapshot)),
        Some(app("org.example.fire000"))
    );
}
