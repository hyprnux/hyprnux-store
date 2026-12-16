use super::*;
use crate::catalog::license::{License, LicenseKind};
use crate::catalog::listing::{Context, FilterKind, Filters, ListQuery, Sort};
use crate::ui::{test_snapshot, test_snapshot_of};

fn names(snapshot: &Snapshot, list: &[usize]) -> Vec<String> {
    list.iter()
        .map(|at| snapshot.items[*at].name.clone())
        .collect()
}

use crate::ui::test_fire_snapshot as fire_snapshot;

#[test]
fn a_search_sorts_apps_then_tools_then_the_folded_rest() {
    let snapshot = fire_snapshot(3);
    let found = find(&snapshot, "fire");
    assert_eq!(
        names(&snapshot, &found.apps),
        ["Fire 000", "Fire 001", "Fire 002"]
    );
    assert_eq!(names(&snapshot, &found.tools), ["Fire tool"]);
    // System components that are not an exact name are folded away.
    assert!(!found.more.is_empty());
    assert!(found
        .more
        .iter()
        .all(|at| snapshot.items[*at].kind.is_system()));
    assert!(found.matched >= 4 + found.more.len());
    assert_eq!(found.first(), Some(found.apps[0]));
}

#[test]
fn without_app_details_every_hit_is_a_package_and_none_is_folded_away() {
    // An AppStream folder with nothing in it: every package is a system
    // component to the catalog.
    let rows: Vec<(String, bool)> = ["fire-one", "fire-two", "firewall-stack"]
        .iter()
        .map(|name| (name.to_string(), false))
        .collect();
    let snapshot = test_snapshot_of("", &rows);
    assert!(!snapshot.has_app_details());
    let found = find(&snapshot, "fire");
    assert_eq!(found.apps.len(), 3, "the page is never empty");
    assert!(
        found.more.is_empty(),
        "nothing hides under « Plus de résultats »"
    );
    assert_eq!(found.first(), Some(found.apps[0]));
    // With details the same kind of hit is still folded.
    let with_details = fire_snapshot(1);
    assert!(with_details.has_app_details());
    assert!(!find(&with_details, "fire").more.is_empty());
}

#[test]
fn a_system_component_found_by_its_exact_name_is_among_the_apps() {
    let snapshot = fire_snapshot(1);
    let found = find(&snapshot, "firewall-stack");
    assert_eq!(names(&snapshot, &found.apps), ["firewall-stack"]);
    assert!(found.more.is_empty());
}

#[test]
fn the_main_list_stops_at_its_limit() {
    let snapshot = fire_snapshot(MAIN_LIMIT + 30);
    let found = find(&snapshot, "fire");
    assert_eq!(found.apps.len(), MAIN_LIMIT);
    assert!(found.matched > MAIN_LIMIT);
}

#[test]
fn a_query_with_nothing_found_is_empty_and_opens_nothing() {
    let snapshot = test_snapshot("en");
    let found = find(&snapshot, "zzzz");
    assert!(found.is_empty());
    assert_eq!(found.first(), None);
    assert_eq!(found.matched, 0);
}

#[test]
fn the_first_result_is_a_tool_when_no_app_matches() {
    let snapshot = fire_snapshot(0);
    let found = find(&snapshot, "tool");
    assert!(found.apps.is_empty());
    assert_eq!(names(&snapshot, &found.tools), ["Fire tool"]);
    assert_eq!(found.first(), Some(found.tools[0]));
}

#[test]
fn the_results_variant_defaults_to_rows() {
    assert_eq!(Layout::from_variant(None), Layout::Rows);
    assert_eq!(Layout::from_variant(Some("rows")), Layout::Rows);
    assert_eq!(Layout::from_variant(Some("tiles")), Layout::Tiles);
    #[cfg(debug_assertions)]
    assert_eq!(Layout::VARIANTS[0], "rows");
}

fn free() -> Option<License> {
    Some(License {
        custom: false,
        text: "MIT".to_string(),
        kind: LicenseKind::Free,
    })
}

fn query(sort: Sort, free_only: bool) -> ListQuery {
    ListQuery {
        sort,
        filters: Filters {
            free_only,
            ..Filters::default()
        },
    }
}

#[test]
fn a_filtered_result_past_the_limit_is_not_lost() {
    let mut snapshot = fire_snapshot(MAIN_LIMIT + 30);
    // Only the last ten by name hold a free license: far past the 120th.
    for item in &mut snapshot.items {
        if item.name.starts_with("Fire 14") {
            item.license = free();
        }
    }
    let plain = find(&snapshot, "fire");
    assert_eq!(plain.apps.len(), MAIN_LIMIT);
    assert!(
        plain
            .apps
            .iter()
            .all(|at| snapshot.items[*at].license.is_none()),
        "the unfiltered list never reached them"
    );

    let found = find_with(&snapshot, "fire", &query(Sort::Relevance, true));
    assert_eq!(
        names(&snapshot, &found.apps),
        (140..150).map(|n| format!("Fire {n}")).collect::<Vec<_>>()
    );
    assert!(found.tools.is_empty() && found.more.is_empty());
    assert_eq!(
        found.matched, plain.matched,
        "matched is before the filters"
    );
    assert_eq!(found.counts.free, 10);
    assert_eq!(found.counts.kept, 10);
    assert_eq!(found.counts.candidates, plain.matched);
    assert_eq!(found.widen.len(), 1);
    assert_eq!(found.widen[0].filter, FilterKind::Free);
    assert_eq!(found.widen[0].results, plain.matched);
}

#[test]
fn the_lists_are_cut_after_the_sort() {
    let mut snapshot = fire_snapshot(MAIN_LIMIT + 30);
    // The newest are the last by name: A-Z cuts them away, "recent" keeps them.
    for (at, item) in snapshot.items.iter_mut().enumerate() {
        if item.kind == Kind::Application {
            item.updated_at = Some(at as u64);
        }
    }
    let by_name = find_with(&snapshot, "fire", &query(Sort::Name, false));
    assert_eq!(by_name.apps.len(), MAIN_LIMIT);
    assert_eq!(snapshot.items[by_name.apps[0]].name, "Fire 000");
    let recent = find_with(&snapshot, "fire", &query(Sort::Updated, false));
    assert_eq!(recent.apps.len(), MAIN_LIMIT);
    let newest = recent.apps.iter().map(|at| snapshot.items[*at].updated_at);
    assert!(newest.clone().is_sorted_by(|a, b| a >= b));
    assert!(
        recent
            .apps
            .iter()
            .any(|at| snapshot.items[*at].name == "Fire 149"),
        "the newest are kept"
    );
    assert!(!by_name
        .apps
        .iter()
        .any(|at| snapshot.items[*at].name == "Fire 149"));
}

#[test]
fn a_filter_reaches_the_folded_rest_and_can_leave_nothing() {
    let mut snapshot = fire_snapshot(3);
    let stack = snapshot
        .items
        .iter_mut()
        .find(|item| item.name == "firewall-stack")
        .unwrap();
    stack.license = free();
    let found = find_with(&snapshot, "fire", &query(Sort::Relevance, true));
    assert!(found.apps.is_empty() && found.tools.is_empty());
    assert_eq!(names(&snapshot, &found.more), ["firewall-stack"]);
    assert_eq!(found.counts.free, 1);

    // Nothing free in the other list: every filtered list is empty, and the
    // matches are still counted, for the page that offers to widen.
    let snapshot = fire_snapshot(3);
    let found = find_with(&snapshot, "fire", &query(Sort::Relevance, true));
    assert!(found.is_empty());
    assert!(found.matched >= 4);
    assert_eq!(found.counts.kept, 0);
    assert_eq!(found.widen[0].results, found.matched);
}

#[test]
fn the_search_with_no_filter_is_the_plain_search() {
    let snapshot = fire_snapshot(MAIN_LIMIT + 30);
    let plain = find(&snapshot, "fire");
    let listed = find_with(&snapshot, "fire", &ListQuery::new(Context::Search));
    assert_eq!(plain, listed);
    assert!(plain.widen.is_empty());
    assert_eq!(plain.counts.candidates, plain.matched);
    assert_eq!(plain.counts.kept, plain.matched);
}

#[test]
fn filters_that_leave_nothing_suggest_the_first_apps_of_the_widest_widening() {
    let mut snapshot = fire_snapshot(5);
    // Every app « fire » finds declares a non-free license, and the rest
    // declares none: « Libre uniquement » hides all of them.
    for item in &mut snapshot.items {
        if item.kind == Kind::Application {
            item.license = Some(License {
                custom: false,
                text: "Proprietary".to_string(),
                kind: LicenseKind::NonFree,
            });
        }
    }
    let found = find_with(&snapshot, "fire", &query(Sort::Name, true));
    assert!(found.is_empty());
    let suggested = found.suggested.expect("something to suggest");
    assert_eq!(suggested.filter, FilterKind::Free);
    assert_eq!(suggested.results, found.matched);
    // The first three of the list without the filter, in the sort asked,
    // and never the folded rest.
    assert_eq!(
        names(&snapshot, &suggested.items),
        ["Fire 000", "Fire 001", "Fire 002"]
    );
}

#[test]
fn nothing_is_suggested_when_the_filters_keep_something_or_there_are_none() {
    let mut snapshot = fire_snapshot(3);
    snapshot.items[0].license = free();
    let kept = find_with(&snapshot, "fire", &query(Sort::Relevance, true));
    assert!(kept.counts.kept > 0 && kept.suggested.is_none());
    let plain = find_with(&snapshot, "fire", &query(Sort::Relevance, false));
    assert!(plain.suggested.is_none());
    // A search that matched nothing has nothing to widen either.
    let nothing = find_with(&snapshot, "zzzzzz", &query(Sort::Relevance, true));
    assert!(nothing.suggested.is_none());
}

/// A snapshot with the AUR's apps shown (`sources.aur.browse` on): the fire
/// apps, and `aurpaint` and `aurnotes`, both with the keyword `drawing`.
fn with_community() -> Snapshot {
    fire_snapshot(2).with_community(Some(std::sync::Arc::new(crate::aur::fixture::community())))
}

#[test]
fn basic_shows_the_aur_only_with_it_on_and_advanced_shows_it_last() {
    let snapshot = with_community();
    let list = ListQuery::new(Context::Search);
    // Basic, the AUR only seen (`browse`): nothing of it.
    let basic = find_at(&snapshot, "aurpaint", &list, Level::Basic, false);
    assert!(basic.community.is_empty());
    assert!(basic.is_none());
    // The plain search of the tests is Basic too.
    assert!(find(&snapshot, "drawing").community.is_empty());

    // Basic with the AUR on (`enabled`) finds what Advanced finds.
    let community = snapshot.community.as_ref().unwrap();
    let aur_names = |found: &Found| -> Vec<String> {
        found
            .community
            .iter()
            .map(|at| community.items[*at].name.clone())
            .collect()
    };
    let basic_on = find_at(&snapshot, "aurpaint", &list, Level::Basic, true);
    assert_eq!(aur_names(&basic_on), ["aurpaint"]);
    for aur_on in [false, true] {
        let advanced = find_at(&snapshot, "aurpaint", &list, Level::Advanced, aur_on);
        assert_eq!(aur_names(&advanced), ["aurpaint"], "advanced, on {aur_on}");
        assert_eq!(advanced, basic_on);
    }
    let advanced = find_at(&snapshot, "aurpaint", &list, Level::Advanced, false);
    assert!(
        advanced.is_empty(),
        "none of the catalog's own lists holds it"
    );
    assert!(!advanced.is_none());
    assert_eq!(
        advanced.first(),
        None,
        "Enter reaches the catalog's own first"
    );

    // The catalog's own results come first and are the same at every
    // level: the AUR's are a list of their own, kept for the end.
    let fire_basic = find_at(&snapshot, "fire", &list, Level::Basic, false);
    for (level, aur_on) in [
        (Level::Basic, true),
        (Level::Advanced, false),
        (Level::Advanced, true),
    ] {
        let fire = find_at(&snapshot, "fire", &list, level, aur_on);
        assert_eq!(fire.apps, fire_basic.apps);
        assert!(fire.community.is_empty());
    }
}

#[test]
fn without_the_aur_shown_advanced_finds_none_of_it() {
    let snapshot = fire_snapshot(2);
    let list = ListQuery::new(Context::Search);
    for aur_on in [false, true] {
        assert!(find_at(&snapshot, "aurpaint", &list, Level::Advanced, aur_on).is_none());
        assert!(find_at(&snapshot, "aurpaint", &list, Level::Basic, aur_on).is_none());
    }
}

#[test]
fn the_snapshot_knows_from_pacmans_rows_whether_the_build_tools_are_there() {
    let build = |rows: &[(&str, bool)]| {
        let rows: Vec<(String, bool)> = rows
            .iter()
            .map(|(name, installed)| (name.to_string(), *installed))
            .collect();
        test_snapshot_of("", &rows).build_tools_installed
    };
    assert_eq!(build(&[("base-devel", true), ("vlc", false)]), Some(true));
    assert_eq!(build(&[("base-devel", false), ("vlc", true)]), Some(false));
    // No row names it: nothing is claimed.
    assert_eq!(build(&[("vlc", true)]), None);
}
