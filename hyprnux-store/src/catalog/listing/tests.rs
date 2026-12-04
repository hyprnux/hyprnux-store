use super::LicenseKind::{Free, NonFree, Unknown};
use super::*;
use crate::catalog::license::License;
use crate::catalog::snapshot::{Endorsement, ItemSource};
use crate::ident::SourceId::{Aur, Flatpak, Pacman};
use crate::ui::{test_category_snapshot, test_snapshot_of};

const ARCH: &[SourceId] = &[Pacman];

struct Row {
    pkg: &'static str,
    name: &'static str,
    license: Option<LicenseKind>,
    updated: Option<u64>,
    sources: &'static [SourceId],
}

/// A row named after its package, offered by pacman.
fn row(pkg: &'static str, license: Option<LicenseKind>, updated: Option<u64>) -> Row {
    Row {
        pkg,
        name: pkg,
        license,
        updated,
        sources: ARCH,
    }
}

impl Row {
    fn named(self, name: &'static str) -> Self {
        Self { name, ..self }
    }

    fn from(self, sources: &'static [SourceId]) -> Self {
        Self { sources, ..self }
    }
}

/// The items of `rows`, in the snapshot's order (by id, so by package).
fn items(rows: &[Row]) -> Vec<Item> {
    let packages: Vec<(String, bool)> = rows.iter().map(|r| (r.pkg.to_string(), false)).collect();
    let mut items = test_snapshot_of("", &packages).items;
    for item in &mut items {
        let row = rows.iter().find(|r| r.pkg == item.id.text()).unwrap();
        item.name = row.name.to_string();
        item.license = row.license.map(|kind| License {
            custom: false,
            text: "test".to_string(),
            kind,
        });
        item.updated_at = row.updated;
        item.sources = row
            .sources
            .iter()
            .map(|source| ItemSource {
                source: *source,
                repos: Vec::new(),
            })
            .collect();
    }
    items
}

fn at(items: &[Item], pkg: &str) -> usize {
    items.iter().position(|i| i.id.text() == pkg).unwrap()
}

/// The packages of `list`, in order.
fn packages<'a>(items: &'a [Item], list: &[usize]) -> Vec<&'a str> {
    list.iter().map(|at| items[*at].id.text()).collect()
}

fn all(items: &[Item]) -> Vec<usize> {
    (0..items.len()).collect()
}

fn query(sort: Sort, free_only: bool, sources: &[SourceId]) -> ListQuery {
    ListQuery {
        sort,
        filters: Filters {
            free_only,
            sources: sources.iter().copied().collect(),
            picks_only: false,
        },
    }
}

/// Eight items for the sorts and the filters.
fn mixed() -> Vec<Item> {
    items(&[
        row("a-free", Some(Free), Some(300)),
        row("b-free", Some(Free), Some(100)).from(&[Pacman, Flatpak]),
        row("c-free", Some(Free), None).from(&[Flatpak]),
        row("d-nonfree", Some(NonFree), Some(200)),
        row("e-unknown", Some(Unknown), Some(50)).from(&[Flatpak]),
        row("f-none", None, Some(400)),
        row("g-free", Some(Free), Some(200)).from(&[Aur]),
        row("h-local", Some(Free), Some(10)).from(&[]),
    ])
}

#[test]
fn a_category_defaults_to_a_to_z_and_a_search_to_relevance() {
    assert_eq!(Sort::default_for(Context::Category), Sort::Name);
    assert_eq!(Sort::default_for(Context::Search), Sort::Relevance);
    assert_eq!(ListQuery::new(Context::Category).sort, Sort::Name);
    assert_eq!(ListQuery::new(Context::Search).sort, Sort::Relevance);
    assert!(ListQuery::new(Context::Search).filters.is_empty());
    // Relevance means something for a search only; the default leads.
    assert_eq!(
        Sort::offered(Context::Category),
        [Sort::Name, Sort::Updated]
    );
    assert_eq!(
        Sort::offered(Context::Search),
        [Sort::Relevance, Sort::Name, Sort::Updated]
    );
    for context in [Context::Category, Context::Search] {
        assert_eq!(Sort::offered(context)[0], Sort::default_for(context));
    }
}

#[test]
fn relevance_keeps_the_order_of_the_candidates() {
    let items = mixed();
    let order = [
        at(&items, "g-free"),
        at(&items, "a-free"),
        at(&items, "f-none"),
        at(&items, "c-free"),
    ];
    let listing = query(Sort::Relevance, false, &[]).apply(&items, &order);
    assert_eq!(listing.items, order);
    // Filters leave the order of what they keep.
    let listing = query(Sort::Relevance, true, &[]).apply(&items, &order);
    assert_eq!(
        packages(&items, &listing.items),
        ["g-free", "a-free", "c-free"]
    );
}

#[test]
fn a_to_z_folds_case_and_accents_and_ties_break_by_id() {
    let items = items(&[
        row("p1", None, None).named("zèbre"),
        row("p2", None, None).named("Apple"),
        row("p3", None, None).named("éclair"),
        row("p4", None, None).named("banana"),
        // Same name: the id decides, whatever the order given.
        row("p6", None, None).named("Same"),
        row("p5", None, None).named("same"),
    ]);
    let listing = query(Sort::Name, false, &[]).apply(&items, &all(&items));
    assert_eq!(
        packages(&items, &listing.items),
        ["p2", "p4", "p3", "p5", "p6", "p1"]
    );
    let mut backwards = all(&items);
    backwards.reverse();
    assert_eq!(
        query(Sort::Name, false, &[])
            .apply(&items, &backwards)
            .items,
        listing.items,
        "the order given never shows"
    );
}

#[test]
fn a_category_keeps_the_order_the_snapshot_gave_it_under_a_to_z() {
    let snapshot = test_category_snapshot(&[("Video", 12), ("Audio", 5)], 0);
    assert!(snapshot.by_category.iter().any(|list| list.len() > 1));
    for list in snapshot.by_category.iter().filter(|list| !list.is_empty()) {
        let mut shuffled = list.clone();
        shuffled.reverse();
        let turn = 3.min(shuffled.len());
        shuffled.rotate_left(turn);
        let listing = query(Sort::Name, false, &[]).apply(&snapshot.items, &shuffled);
        assert_eq!(&listing.items, list);
    }
}

#[test]
fn recently_updated_puts_the_newest_first_and_no_date_last() {
    let items = mixed();
    let listing = query(Sort::Updated, false, &[]).apply(&items, &all(&items));
    // 200 twice: the name decides (d before g). No date after all dates.
    assert_eq!(
        packages(&items, &listing.items),
        [
            "f-none",
            "a-free",
            "d-nonfree",
            "g-free",
            "b-free",
            "e-unknown",
            "h-local",
            "c-free"
        ]
    );
}

#[test]
fn items_with_no_date_keep_name_then_id_order_among_themselves() {
    let items = items(&[
        row("p1", None, None).named("Zed"),
        row("p3", None, None).named("Alpha"),
        row("p2", None, None).named("Alpha"),
        row("p4", None, Some(1)).named("Zzz"),
    ]);
    let listing = query(Sort::Updated, false, &[]).apply(&items, &all(&items));
    assert_eq!(packages(&items, &listing.items), ["p4", "p2", "p3", "p1"]);
}

#[test]
fn free_only_keeps_free_and_leaves_out_unknown_missing_and_non_free() {
    let items = mixed();
    let listing = query(Sort::Name, true, &[]).apply(&items, &all(&items));
    assert_eq!(
        packages(&items, &listing.items),
        ["a-free", "b-free", "c-free", "g-free", "h-local"]
    );
    assert_eq!(listing.counts.kept, 5);
    assert_eq!(listing.counts.free, 5);
    // The unknown one and the one with no license; the non free one is
    // known, so it is not « sans information ».
    assert_eq!(listing.counts.no_info, 2);
    assert_eq!(listing.counts.candidates, 8);
}

#[test]
fn the_counts_are_there_with_every_filter_off() {
    let items = mixed();
    let listing = query(Sort::Name, false, &[]).apply(&items, &all(&items));
    assert_eq!(listing.items.len(), 8);
    assert_eq!(listing.counts.kept, 8);
    assert_eq!(listing.counts.free, 5);
    assert_eq!(listing.counts.no_info, 2);
    assert!(listing.widen.is_empty(), "no filter, nothing to widen");
}

#[test]
fn the_source_filter_keeps_what_any_chosen_source_offers() {
    let items = mixed();
    let flatpak = query(Sort::Name, false, &[Flatpak]).apply(&items, &all(&items));
    assert_eq!(
        packages(&items, &flatpak.items),
        ["b-free", "c-free", "e-unknown"]
    );
    let either = query(Sort::Name, false, &[Flatpak, Aur]).apply(&items, &all(&items));
    assert_eq!(
        packages(&items, &either.items),
        ["b-free", "c-free", "e-unknown", "g-free"]
    );
    // « h-local » is offered by no source: no source filter keeps it.
    assert!(!either.items.contains(&at(&items, "h-local")));
}

#[test]
fn the_counts_by_source_name_every_source_offered_with_the_free_filter_applied() {
    let items = mixed();
    let listing = query(Sort::Name, false, &[]).apply(&items, &all(&items));
    assert_eq!(
        listing.counts.by_source,
        BTreeMap::from([(Pacman, 4), (Aur, 1), (Flatpak, 3)])
    );
    assert!(listing.counts.offers_source_choice());
    // With « Libre uniquement » on, each count follows it, and a source
    // with nothing left stays listed at 0.
    let items = items_only_flatpak_nonfree();
    let listing = query(Sort::Name, true, &[]).apply(&items, &all(&items));
    assert_eq!(
        listing.counts.by_source,
        BTreeMap::from([(Pacman, 1), (Flatpak, 0)])
    );
}

fn items_only_flatpak_nonfree() -> Vec<Item> {
    items(&[
        row("a", Some(Free), None),
        row("b", Some(NonFree), None).from(&[Flatpak]),
    ])
}

#[test]
fn one_source_is_no_choice() {
    let items = items(&[row("a", Some(Free), None), row("b", None, None)]);
    let listing = query(Sort::Name, false, &[]).apply(&items, &all(&items));
    assert_eq!(listing.counts.by_source, BTreeMap::from([(Pacman, 2)]));
    assert!(!listing.counts.offers_source_choice());
    assert!(!Counts::default().offers_source_choice());
}

#[test]
fn two_filters_combine_with_and() {
    let items = mixed();
    let listing = query(Sort::Name, true, &[Flatpak]).apply(&items, &all(&items));
    assert_eq!(packages(&items, &listing.items), ["b-free", "c-free"]);
    assert_eq!(listing.counts.kept, 2);
}

#[test]
fn widen_gives_the_results_without_each_filter_that_is_on() {
    let items = mixed();
    let listing = query(Sort::Name, true, &[Flatpak]).apply(&items, &all(&items));
    // Without Free: the Flatpak ones, 3. Without the source: the free ones, 5.
    assert_eq!(
        listing.widen,
        [
            Widen {
                filter: FilterKind::Free,
                results: 3
            },
            Widen {
                filter: FilterKind::Source,
                results: 5
            },
        ]
    );
    // One filter on: only its entry, and it is the whole candidate list.
    let free = query(Sort::Name, true, &[]).apply(&items, &all(&items));
    assert_eq!(
        free.widen,
        [Widen {
            filter: FilterKind::Free,
            results: 8
        }]
    );
    let source = query(Sort::Name, false, &[Aur]).apply(&items, &all(&items));
    assert_eq!(
        source.widen,
        [Widen {
            filter: FilterKind::Source,
            results: 8
        }]
    );
}

#[test]
fn the_widest_widening_is_the_filter_whose_removal_shows_the_most() {
    let items = mixed();
    let both = query(Sort::Name, true, &[Flatpak]).apply(&items, &all(&items));
    // Without the source: 5; without Free: 3.
    assert_eq!(
        both.widest(),
        Some(Widen {
            filter: FilterKind::Source,
            results: 5
        })
    );
    let none = query(Sort::Name, false, &[]).apply(&items, &all(&items));
    assert_eq!(none.widest(), None);
    // The query without that filter keeps its sort and its other filter.
    let asked = query(Sort::Updated, true, &[Flatpak]);
    let without = asked.without(FilterKind::Source);
    assert_eq!(without.sort, Sort::Updated);
    assert!(without.filters.free_only && without.filters.sources.is_empty());
    let without = asked.without(FilterKind::Free);
    assert!(!without.filters.free_only && without.filters.sources.contains(&Flatpak));
}

#[test]
fn the_counts_of_a_filter_follow_the_other_filter() {
    let items = mixed();
    // Flatpak on: of its 3 items, 2 are free and 1 has no information.
    let listing = query(Sort::Name, false, &[Flatpak]).apply(&items, &all(&items));
    assert_eq!(listing.counts.free, 2);
    assert_eq!(listing.counts.no_info, 1);
    assert_eq!(listing.counts.candidates, 8);
    assert_eq!(listing.counts.kept, 3);
}

#[test]
fn filters_that_keep_nothing_still_say_what_would_widen() {
    let items = mixed();
    let listing = query(Sort::Name, true, &[Aur, Flatpak]).apply(&items, &all(&items));
    assert_eq!(
        packages(&items, &listing.items),
        ["b-free", "c-free", "g-free"]
    );

    let items = items_only_flatpak_nonfree();
    let none = query(Sort::Name, true, &[Flatpak]).apply(&items, &all(&items));
    assert!(none.items.is_empty());
    assert_eq!(none.counts.kept, 0);
    assert_eq!(none.counts.candidates, 2);
    assert_eq!(
        none.widen,
        [
            Widen {
                filter: FilterKind::Free,
                results: 1
            },
            Widen {
                filter: FilterKind::Source,
                results: 1
            },
        ]
    );
}

#[test]
fn no_candidate_gives_an_empty_listing() {
    let items = mixed();
    let listing = query(Sort::Updated, true, &[Flatpak]).apply(&items, &[]);
    assert!(listing.items.is_empty());
    assert_eq!(listing.counts, Counts::default());
    assert_eq!(
        listing.widen,
        [
            Widen {
                filter: FilterKind::Free,
                results: 0
            },
            Widen {
                filter: FilterKind::Source,
                results: 0
            },
        ]
    );
    let nothing = query(Sort::Name, false, &[]).apply(&[], &[0, 1]);
    assert!(nothing.items.is_empty(), "an index past the end is skipped");
    assert_eq!(nothing.counts.candidates, 0);
}

#[test]
fn only_the_candidates_given_are_listed_and_counted() {
    let items = mixed();
    let some = [
        at(&items, "a-free"),
        at(&items, "f-none"),
        at(&items, "e-unknown"),
    ];
    let listing = query(Sort::Name, true, &[]).apply(&items, &some);
    assert_eq!(packages(&items, &listing.items), ["a-free"]);
    assert_eq!(listing.counts.candidates, 3);
    assert_eq!(listing.counts.no_info, 2);
    assert_eq!(listing.widen[0].results, 3);
}

#[test]
fn the_filters_report_which_are_on() {
    let mut filters = Filters::default();
    assert!(filters.is_empty());
    assert_eq!(filters.active_count(), 0);
    filters.free_only = true;
    assert!(!filters.is_empty());
    assert!(filters.is_active(FilterKind::Free));
    assert!(!filters.is_active(FilterKind::Source));
    filters.sources.insert(Flatpak);
    assert_eq!(filters.active_count(), 2);
    filters.picks_only = true;
    assert!(filters.is_active(FilterKind::Picks));
    assert_eq!(filters.active_count(), 3);
    assert!(!filters.without(FilterKind::Picks).picks_only);
    assert!(filters.without(FilterKind::Picks).free_only);
}

/// `mixed()` with a-free, d-nonfree and h-local picked.
fn picked() -> Vec<Item> {
    let mut items = mixed();
    for pkg in ["a-free", "d-nonfree", "h-local"] {
        let at = at(&items, pkg);
        items[at].endorsement = Some(Endorsement::Pick);
    }
    items
}

fn picks_query(free_only: bool, sources: &[SourceId]) -> ListQuery {
    let mut list = query(Sort::Name, free_only, sources);
    list.filters.picks_only = true;
    list
}

#[test]
fn the_picks_filter_keeps_only_what_the_team_picked() {
    let items = picked();
    let listing = picks_query(false, &[]).apply(&items, &all(&items));
    assert_eq!(
        packages(&items, &listing.items),
        ["a-free", "d-nonfree", "h-local"]
    );
    // Off, everything stays; an item with no endorsement never matches it.
    let off = query(Sort::Name, false, &[]).apply(&items, &all(&items));
    assert_eq!(off.items.len(), 8);
    let none = mixed();
    assert!(picks_query(false, &[])
        .apply(&none, &all(&none))
        .items
        .is_empty());
}

#[test]
fn the_picks_filter_combines_with_the_others_and_widens_like_them() {
    let items = picked();
    let both = picks_query(true, &[]).apply(&items, &all(&items));
    assert_eq!(packages(&items, &both.items), ["a-free", "h-local"]);
    assert_eq!(
        both.widen,
        [
            // Without Free: the three picks. Without the picks: the free ones.
            Widen {
                filter: FilterKind::Free,
                results: 3
            },
            Widen {
                filter: FilterKind::Picks,
                results: 5
            },
        ]
    );
    // The source filter: a pick no chosen source offers (h-local, none) goes.
    let source = picks_query(false, &[Pacman]).apply(&items, &all(&items));
    assert_eq!(packages(&items, &source.items), ["a-free", "d-nonfree"]);
    assert_eq!(source.widen.len(), 2);
}

#[test]
fn the_picks_count_says_what_the_filter_alone_would_keep() {
    let items = picked();
    // Off: all three picks are counted, and nothing else changes.
    let off = query(Sort::Name, false, &[]).apply(&items, &all(&items));
    assert_eq!(off.counts.picks, 3);
    assert_eq!(off.counts.kept, 8);
    // Free is on: the picks that are free (a-free, h-local).
    let free = query(Sort::Name, true, &[]).apply(&items, &all(&items));
    assert_eq!(free.counts.picks, 2);
    // The picks filter itself does not shrink its own count; the others
    // follow it (by_source, free).
    let on = picks_query(false, &[]).apply(&items, &all(&items));
    assert_eq!(on.counts.picks, 3);
    assert_eq!(on.counts.free, 2);
    assert_eq!(on.counts.by_source[&Pacman], 2);
    assert_eq!(on.counts.kept, 3);
    // Not known to the engine: the caller holding the snapshot says it.
    assert!(!on.counts.picks_offered);
}
