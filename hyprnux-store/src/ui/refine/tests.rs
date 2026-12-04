//! The sort and filters of a category page, as the person meets them: the
//! words, the chips, the counts, and which rows the Filters window has.

use super::*;
use crate::catalog::categories::Category;
use crate::catalog::license::LicenseKind::{self, Free, NonFree};
use crate::catalog::snapshot::{Endorsement, ItemSource, Snapshot};
use crate::ident::SourceId::{Aur, Flatpak, Pacman};
use crate::ui::test_licensed_snapshot;

const GPL: Option<(&str, LicenseKind)> = Some(("GPL-3.0-only", Free));
const PROPRIETARY: Option<(&str, LicenseKind)> = Some(("Proprietary", NonFree));

fn query() -> ListQuery {
    ListQuery::new(Context::Category)
}

fn free_only() -> ListQuery {
    let mut list = query();
    list.filters.free_only = true;
    list
}

fn shown(snapshot: &Snapshot, list: &ListQuery) -> Shown {
    Shown::of(snapshot, Category::Internet, list)
}

fn bar(tag: &str, level: Level, shown: &Shown) -> Bar {
    Bar::new(
        &I18n::builtin_for(tag),
        level,
        shown.basis(),
        Open::default(),
    )
}

fn names(snapshot: &Snapshot, shown: &Shown) -> Vec<String> {
    shown
        .listing
        .items
        .iter()
        .map(|at| snapshot.items[*at].name.clone())
        .collect()
}

/// `snapshot` with the item named `name` offered by `sources` alone.
fn offered_by(snapshot: &mut Snapshot, name: &str, sources: &[SourceId]) {
    let item = snapshot
        .items
        .iter_mut()
        .find(|item| item.name == name)
        .unwrap();
    item.sources = sources
        .iter()
        .map(|source| ItemSource {
            source: *source,
            repos: Vec::new(),
        })
        .collect();
}

#[test]
fn a_category_starts_sorted_a_to_z_and_offers_the_name_and_the_update_sorts_only() {
    let snapshot = test_licensed_snapshot(&[GPL, GPL, GPL]);
    let shown = shown(&snapshot, &query());
    assert_eq!(shown.query.sort, Sort::Name);
    assert_eq!(
        names(&snapshot, &shown),
        ["Network 000", "Network 001", "Network 002"]
    );
    for (tag, updated) in [("en", "Recently updated"), ("fr", "Mise à jour récente")] {
        let bar = bar(tag, Level::Basic, &shown);
        assert_eq!(bar.sort, Sort::Name, "{tag}");
        assert_eq!(bar.sort_value, "A–Z", "{tag}");
        let offered: Vec<&str> = bar.sort_options.iter().map(|(_, n)| n.as_str()).collect();
        // No relevance (a category has no ranking) and no popularity.
        assert_eq!(offered, ["A–Z", updated], "{tag}");
    }
    assert_eq!(bar("en", Level::Basic, &shown).sort_prefix, "Sort:");
    assert_eq!(bar("fr", Level::Basic, &shown).sort_prefix, "Trier\u{a0}:");
}

#[test]
fn the_update_sort_puts_the_newest_build_first_and_the_undated_last() {
    let mut snapshot = test_licensed_snapshot(&[GPL, GPL, GPL]);
    for (name, date) in [("Network 000", Some(10)), ("Network 001", Some(30))] {
        let item = snapshot.items.iter_mut().find(|i| i.name == name).unwrap();
        item.updated_at = date;
    }
    let mut list = query();
    Refine::Sort(Sort::Updated).apply(&mut list);
    let shown = shown(&snapshot, &list);
    assert_eq!(
        names(&snapshot, &shown),
        ["Network 001", "Network 000", "Network 002"]
    );
    assert_eq!(
        bar("en", Level::Basic, &shown).sort_value,
        "Recently updated"
    );
}

#[test]
fn free_only_chips_and_counts_say_what_the_filter_keeps_and_what_declares_nothing() {
    // Two free, one restricted, one with no license at all.
    let snapshot = test_licensed_snapshot(&[GPL, PROPRIETARY, None, GPL]);
    let off = shown(&snapshot, &query());
    for tag in ["en", "fr"] {
        let bar = bar(tag, Level::Basic, &off);
        assert!(bar.chips.is_empty(), "{tag}: no filter, no chip");
        assert_eq!(bar.active, 0, "{tag}");
    }
    let on = shown(&snapshot, &free_only());
    assert_eq!(on.listing.counts.kept, 2);
    assert_eq!(names(&snapshot, &on), ["Network 000", "Network 003"]);
    for (tag, chip, basis, unknown) in [
        (
            "en",
            "Free software only",
            "Based on the declared license",
            "1 with no information",
        ),
        (
            "fr",
            "Libre uniquement",
            "D’après la licence déclarée",
            "1 sans information",
        ),
    ] {
        let bar = bar(tag, Level::Basic, &on);
        assert_eq!(bar.active, 1, "{tag}");
        assert_eq!(
            bar.chips,
            [(Refine::FreeOnly(false), chip.to_string())],
            "{tag}"
        );
        assert_eq!(bar.free.label, chip, "{tag}");
        assert!(bar.free.on, "{tag}");
        // The promise is the declared license, never more, and the apps
        // that declare none are counted, not guessed free.
        assert_eq!(bar.free.note, format!("{basis} · {unknown}"), "{tag}");
    }
    // Everything declares a license: the line has no count to give.
    let declared = test_licensed_snapshot(&[GPL, PROPRIETARY]);
    let all = shown(&declared, &free_only());
    assert_eq!(
        bar("en", Level::Basic, &all).free.note,
        "Based on the declared license"
    );
}

#[test]
fn a_chip_takes_its_own_filter_off_and_the_sort_stays() {
    let mut list = free_only();
    Refine::Sort(Sort::Updated).apply(&mut list);
    Refine::Source(Flatpak, true).apply(&mut list);
    assert_eq!(list.filters.active_count(), 2);

    let snapshot = test_licensed_snapshot(&[GPL]);
    let on = shown(&snapshot, &list);
    let bar = bar("en", Level::Advanced, &on);
    assert_eq!(bar.chips.len(), 2);
    // Each chip carries the change that removes it.
    let mut left = list.clone();
    bar.chips[0].0.apply(&mut left);
    assert!(!left.filters.free_only && left.filters.sources.contains(&Flatpak));
    bar.chips[1].0.apply(&mut left);
    assert!(left.filters.is_empty());
    assert_eq!(left.sort, Sort::Updated, "the sort is not a filter");

    let mut reset = list.clone();
    Refine::ResetFilters.apply(&mut reset);
    assert!(reset.filters.is_empty() && reset.sort == Sort::Updated);
    let mut widened = list;
    Refine::Remove(FilterKind::Source).apply(&mut widened);
    assert!(widened.filters.free_only && widened.filters.sources.is_empty());
}

#[test]
fn the_source_row_is_there_in_advanced_only_and_only_with_a_choice_to_make() {
    let mut snapshot = test_licensed_snapshot(&[GPL, GPL, GPL]);
    let one = shown(&snapshot, &query());
    for level in [Level::Basic, Level::Advanced] {
        assert!(
            bar("en", level, &one).sources.is_none(),
            "{level:?}: one source, nothing to choose"
        );
    }
    // A second source (not offered by any backend yet) brings the row.
    offered_by(&mut snapshot, "Network 001", &[Flatpak]);
    offered_by(&mut snapshot, "Network 002", &[Pacman, Aur]);
    let two = shown(&snapshot, &query());
    assert!(
        bar("en", Level::Basic, &two).sources.is_none(),
        "Basic never shows it"
    );
    let row = bar("en", Level::Advanced, &two).sources.unwrap();
    assert_eq!(row.title, "Source");
    assert_eq!(row.tag, "Advanced");
    let labels: Vec<(SourceId, bool, &str)> = row
        .options
        .iter()
        .map(|(source, chosen, label)| (*source, *chosen, label.as_str()))
        .collect();
    assert_eq!(
        labels,
        [
            (Pacman, false, "Arch repository 2"),
            (Aur, false, "AUR 1"),
            (Flatpak, false, "Flatpak 1"),
        ]
    );
    // A chosen source is on, and has its chip.
    let mut list = query();
    Refine::Source(Flatpak, true).apply(&mut list);
    let chosen = bar("en", Level::Advanced, &shown(&snapshot, &list));
    assert_eq!(
        chosen.chips,
        [(Refine::Source(Flatpak, false), "Flatpak".to_string())]
    );
    assert!(chosen
        .sources
        .unwrap()
        .options
        .iter()
        .any(|(s, on, _)| *s == Flatpak && *on));
}

#[test]
fn the_meta_line_shows_the_source_in_advanced_and_never_in_basic() {
    let mut snapshot = test_licensed_snapshot(&[GPL, None]);
    let named = |snapshot: &Snapshot, n: usize| {
        snapshot
            .items
            .iter()
            .find(|item| item.name == format!("Network {n:03}"))
            .unwrap()
            .clone()
    };
    for (tag, source, unspecified) in [
        ("en", "Arch repository (extra)", "License not specified"),
        ("fr", "Dépôt Arch (extra)", "Licence non précisée"),
    ] {
        let i18n = I18n::builtin_for(tag);
        let item = named(&snapshot, 0);
        let basic = meta(&item, Level::Basic, &i18n);
        assert_eq!(basic.source, None, "{tag}");
        assert_eq!(basic.parts().collect::<Vec<_>>(), ["GPL-3.0-only"], "{tag}");
        let advanced = meta(&item, Level::Advanced, &i18n);
        assert_eq!(
            advanced.parts().collect::<Vec<_>>(),
            [source, "GPL-3.0-only"],
            "{tag}"
        );
        // No declared license: Basic says so, Advanced has no text to give.
        let bare = named(&snapshot, 1);
        assert_eq!(
            meta(&bare, Level::Basic, &i18n).parts().collect::<Vec<_>>(),
            [unspecified],
            "{tag}"
        );
        assert_eq!(meta(&bare, Level::Advanced, &i18n).license, None, "{tag}");
    }
    // A source with no repository is named alone.
    offered_by(&mut snapshot, "Network 000", &[Flatpak]);
    let item = named(&snapshot, 0);
    assert_eq!(
        meta(&item, Level::Advanced, &I18n::builtin_for("en"))
            .source
            .as_deref(),
        Some("Flatpak")
    );
}

#[test]
fn filters_that_keep_nothing_offer_one_button_per_filter_with_what_it_would_give() {
    let snapshot = test_licensed_snapshot(&[PROPRIETARY, PROPRIETARY, None]);
    let on = shown(&snapshot, &free_only());
    assert!(on.listing.items.is_empty());
    assert_eq!(on.listing.counts.candidates, 3);
    let en = bar("en", Level::Basic, &on);
    assert_eq!(en.no_match.title, "No app matches these filters");
    assert_eq!(
        en.no_match.widen,
        [(
            Refine::Remove(FilterKind::Free),
            "Without “Free software only”: 3 apps".to_string()
        )]
    );
    let fr = bar("fr", Level::Basic, &on);
    assert_eq!(
        fr.no_match.widen[0].1,
        "Sans «\u{a0}Libre uniquement\u{a0}»\u{a0}: 3 apps"
    );
    // No filter on: no button to offer.
    let off = shown(&snapshot, &query());
    assert!(bar("en", Level::Basic, &off).no_match.widen.is_empty());
}

#[test]
fn the_filters_window_opens_and_closes_by_itself_and_a_sort_choice_closes_the_sort_menu() {
    let open = Open::default();
    assert!(open.with_filters(true).filters);
    assert!(!open.with_filters(true).with_filters(false).filters);
    let both = Open {
        filters: true,
        sort: true,
    };
    assert_eq!(
        both.after_sort_choice(),
        Open {
            filters: true,
            sort: false
        }
    );
}

#[test]
fn the_bar_is_kept_while_its_inputs_are_the_same_and_rebuilt_when_one_changes() {
    let snapshot = test_licensed_snapshot(&[GPL, PROPRIETARY, GPL]);
    let list = query();
    let shown_now = shown(&snapshot, &list);
    let i18n = I18n::builtin_for("en");
    let built = Bar::new(&i18n, Level::Basic, shown_now.basis(), Open::default());
    let same = |i18n: &I18n, level, shown: &Shown, open| {
        built.is_built_from(i18n, level, shown.basis(), open)
    };
    assert!(same(&i18n, Level::Basic, &shown_now, Open::default()));
    // Other items of the list, same counts: nothing to redraw.
    let mut reordered = shown_now.clone();
    reordered.listing.items.reverse();
    assert!(same(&i18n, Level::Basic, &reordered, Open::default()));
    // Each input, alone.
    assert!(!same(&i18n, Level::Advanced, &shown_now, Open::default()));
    assert!(!same(
        &I18n::builtin_for("fr"),
        Level::Basic,
        &shown_now,
        Open::default()
    ));
    // The region alone: the same language with other digits.
    let tag = |text: &str| hyprnux_i18n::locale::parse_tag(text).expect("a tag");
    let en_us = I18n::builtin_with_region("en", &tag("en-US"));
    let en_fr = I18n::builtin_with_region("en", &tag("fr-FR"));
    let basis = shown_now.basis();
    let built_us = Bar::new(&en_us, Level::Basic, basis, Open::default());
    assert!(built_us.is_built_from(&en_us, Level::Basic, basis, Open::default()));
    assert!(!built_us.is_built_from(&en_fr, Level::Basic, basis, Open::default()));
    assert!(!same(
        &i18n,
        Level::Basic,
        &shown_now,
        Open {
            sort: true,
            filters: false
        }
    ));
    assert!(!same(
        &i18n,
        Level::Basic,
        &shown(&snapshot, &free_only()),
        Open::default()
    ));
    let mut counted = shown_now.clone();
    counted.listing.counts.no_info += 1;
    assert!(!same(&i18n, Level::Basic, &counted, Open::default()));
}

#[test]
fn a_search_offers_relevance_first_and_a_category_does_not_and_the_sort_trigger_follows_the_default(
) {
    let snapshot = test_licensed_snapshot(&[GPL, GPL]);
    let i18n = I18n::builtin_for("en");
    let list = ListQuery::new(Context::Search);
    let counts = shown(&snapshot, &query()).listing.counts;
    let basis = |context, query| Basis {
        context,
        query,
        counts: &counts,
        widen: &[],
    };
    let searching = Bar::new(
        &i18n,
        Level::Basic,
        basis(Context::Search, &list),
        Open::default(),
    );
    let offered: Vec<&str> = searching
        .sort_options
        .iter()
        .map(|(_, name)| name.as_str())
        .collect();
    assert_eq!(offered, ["Relevance", "A–Z", "Recently updated"]);
    assert_eq!(searching.sort_value, "Relevance");
    assert!(
        !searching.sort_is_changed(),
        "Relevance is the search default"
    );
    let by_name = ListQuery {
        sort: Sort::Name,
        ..list.clone()
    };
    let named = Bar::new(
        &i18n,
        Level::Basic,
        basis(Context::Search, &by_name),
        Open::default(),
    );
    assert!(named.sort_is_changed());
    // The same Name sort is the category's default.
    let category = Bar::new(
        &i18n,
        Level::Basic,
        basis(Context::Category, &by_name),
        Open::default(),
    );
    assert!(!category.sort_is_changed());
    assert_eq!(category.sort_options.len(), 2);
}

#[test]
fn only_a_search_has_the_widen_link_and_only_while_it_keeps_some() {
    let snapshot = test_licensed_snapshot(&[GPL, PROPRIETARY, PROPRIETARY]);
    let i18n = I18n::builtin_for("en");
    let on = free_only();
    let listing = shown(&snapshot, &on).listing;
    fn basis<'a>(context: Context, query: &'a ListQuery, listing: &'a Listing) -> Basis<'a> {
        Basis {
            context,
            query,
            counts: &listing.counts,
            widen: &listing.widen,
        }
    }
    let search = Bar::new(
        &i18n,
        Level::Basic,
        basis(Context::Search, &on, &listing),
        Open::default(),
    );
    assert!(
        search.add.is_none(),
        "Free is on and Basic has no other filter: nothing to add"
    );
    assert_eq!(
        search.widen_link.as_ref().map(|(_, text)| text.as_str()),
        Some("Without “Free software only”: 3 results")
    );
    // A category: the chip is its own, no add, no link.
    let category = Bar::new(
        &i18n,
        Level::Basic,
        basis(Context::Category, &on, &listing),
        Open::default(),
    );
    assert!(category.add.is_none() && category.widen_link.is_none());
    // Nothing kept: the empty result says it, the link would repeat it.
    let none = shown(&test_licensed_snapshot(&[PROPRIETARY, PROPRIETARY]), &on).listing;
    let empty = Bar::new(
        &i18n,
        Level::Basic,
        basis(Context::Search, &on, &none),
        Open::default(),
    );
    assert!(empty.widen_link.is_none());
    assert_eq!(empty.no_match.title, "No results with these filters");
    assert_eq!(
        empty.no_match.suggest.as_deref(),
        Some("Without “Free software only”")
    );
    // No filter, no chip, so no add.
    let off = query();
    let plain = Bar::new(
        &i18n,
        Level::Basic,
        Basis {
            context: Context::Search,
            query: &off,
            counts: &listing.counts,
            widen: &[],
        },
        Open::default(),
    );
    assert!(plain.add.is_none() && plain.widen_link.is_none());
}

#[test]
fn add_a_filter_is_offered_only_while_a_filter_of_the_level_is_still_off() {
    let mut snapshot = test_licensed_snapshot(&[GPL, GPL, PROPRIETARY]);
    let on = free_only();
    let search = |level: Level, snapshot: &Snapshot, list: &ListQuery| {
        let listing = Shown::of(snapshot, Category::Internet, list).listing;
        let basis = Basis {
            context: Context::Search,
            query: list,
            counts: &listing.counts,
            widen: &listing.widen,
        };
        Bar::new(&I18n::builtin_for("en"), level, basis, Open::default()).add
    };
    // One source: Free is the only filter and it is on, in both levels.
    for level in [Level::Basic, Level::Advanced] {
        assert_eq!(search(level, &snapshot, &on), None, "{level:?}");
    }
    // Two sources: Advanced has a Source filter still off; Basic does not.
    offered_by(&mut snapshot, "Network 001", &[Flatpak]);
    assert_eq!(search(Level::Basic, &snapshot, &on), None);
    assert_eq!(
        search(Level::Advanced, &snapshot, &on).as_deref(),
        Some("Add a filter")
    );
    // Once a source is chosen, every filter is on again.
    let mut both = free_only();
    Refine::Source(Flatpak, true).apply(&mut both);
    assert_eq!(search(Level::Advanced, &snapshot, &both), None);
}

#[test]
fn basic_cards_say_not_specified_only_for_nothing_declared_and_custom_for_a_custom_license() {
    use crate::catalog::license::classify;
    // The licenses as the classifier reads what a packager wrote.
    let declared = [
        classify(["custom"]),                              // 0: plain custom
        classify(["custom:Some License"]),                 // 1: custom, named
        classify(["LicenseRef-Obsidian"]),                 // 2: SPDX LicenseRef
        classify(["GPL-2.0-or-later"]),                    // 3: known, free
        classify(["Proprietary-EULA WITH Odd-Rider"]),     // 4: declared, not placed
        classify(["GPL-2.0-only", "custom"]),              // 5: several entries
        classify(["GPL-2.0-only WITH Unknown-exception"]), // 6: unplaced exception
        None,                                              // 7: nothing declared
    ];
    let mut snapshot = test_licensed_snapshot(&[None; 8]);
    for (n, license) in declared.iter().enumerate() {
        snapshot
            .items
            .iter_mut()
            .find(|item| item.name == format!("Network {n:03}"))
            .unwrap()
            .license = license.clone();
    }
    let line = |n: usize, level: Level, tag: &str| {
        let item = snapshot
            .items
            .iter()
            .find(|item| item.name == format!("Network {n:03}"))
            .unwrap();
        meta(item, level, &I18n::builtin_for(tag)).license
    };
    for (tag, custom, unspecified) in [
        ("en", "Custom license", "License not specified"),
        ("fr", "Licence personnalisée", "Licence non précisée"),
    ] {
        // Basic: custom and LicenseRef read as a custom license.
        for n in [0, 1, 2] {
            assert_eq!(
                line(n, Level::Basic, tag).as_deref(),
                Some(custom),
                "{tag} {n}"
            );
        }
        // Declared, whatever the classifier made of it: its own text, never
        // « not specified ».
        for n in [3, 4, 5, 6] {
            let text = declared[n].as_ref().unwrap().text.clone();
            let shown = line(n, Level::Basic, tag).unwrap();
            assert_eq!(shown, text, "{tag} {n}");
            assert_ne!(shown, unspecified, "{tag} {n}");
        }
        assert_eq!(line(7, Level::Basic, tag).as_deref(), Some(unspecified));
        // Advanced: the packager's exact text, nothing for nothing.
        assert_eq!(line(0, Level::Advanced, tag).as_deref(), Some("Custom"));
        assert_eq!(
            line(1, Level::Advanced, tag).as_deref(),
            Some("Some License")
        );
        assert_eq!(line(2, Level::Advanced, tag).as_deref(), Some("Obsidian"));
        assert_eq!(
            line(6, Level::Advanced, tag),
            declared[6].as_ref().map(|l| l.text.clone())
        );
        assert_eq!(line(7, Level::Advanced, tag), None);
    }
}

#[test]
fn the_suggest_title_names_the_filter_whose_removal_gave_the_suggested_apps_even_on_a_tie() {
    use crate::catalog::listing::{FilterKind, Widen};
    // Free and Flatpak are both on and nothing passes both. Two apps are
    // free but from Pacman; two are from Flatpak but not free: taking either
    // filter off gives 2 results, a tie.
    let mut snapshot = test_licensed_snapshot(&[GPL, GPL, PROPRIETARY, PROPRIETARY]);
    for name in ["Network 002", "Network 003"] {
        offered_by(&mut snapshot, name, &[Flatpak]);
    }
    let mut list = ListQuery::new(Context::Search);
    list.filters.free_only = true;
    list.filters.sources.insert(Flatpak);
    let found = crate::ui::search::find_with(&snapshot, "network", &list);
    assert_eq!(found.counts.kept, 0, "nothing passes both filters");
    assert_eq!(
        found.widen.iter().map(|w| w.results).collect::<Vec<_>>(),
        [2, 2],
        "a tie between the two filters"
    );
    let suggested = found.suggested.as_ref().expect("the filters leave nothing");
    let widest = Widen::widest(&found.widen).unwrap();
    assert_eq!(suggested.filter, widest.filter);

    // The suggested apps are what taking that filter off keeps...
    let wider = snapshot.list(
        &list.without(suggested.filter),
        &(0..snapshot.items.len()).collect::<Vec<_>>(),
    );
    assert_eq!(
        suggested.items,
        wider
            .items
            .iter()
            .copied()
            .take(suggested.items.len())
            .collect::<Vec<_>>()
    );
    // ...and the title words that same filter, in both languages.
    for tag in ["en", "fr"] {
        let i18n = I18n::builtin_for(tag);
        let bar = Bar::new(
            &i18n,
            Level::Advanced,
            Basis {
                context: Context::Search,
                query: &list,
                counts: &found.counts,
                widen: &found.widen,
            },
            Open::default(),
        );
        let name = match suggested.filter {
            FilterKind::Free => i18n.t(keys::LIST_FILTERS_FREE),
            FilterKind::Source => i18n.t(keys::LIST_ADVANCED_SOURCE_TITLE),
            FilterKind::Picks => i18n.t(keys::PICK_FILTER),
        };
        let expected = i18n.t_with(keys::LIST_NO_MATCH_SUGGEST, &[("filter", &name)]);
        assert_eq!(
            bar.no_match.suggest.as_deref(),
            Some(expected.as_str()),
            "{tag}"
        );
    }
}

/// Three network apps, the first and the third picked.
fn picked_snapshot() -> Snapshot {
    let mut snapshot = test_licensed_snapshot(&[GPL, PROPRIETARY, GPL]);
    for at in [0, 2] {
        snapshot.items[at].endorsement = Some(Endorsement::Pick);
    }
    snapshot
}

fn picks_only() -> ListQuery {
    let mut list = query();
    Refine::PicksOnly(true).apply(&mut list);
    list
}

#[test]
fn the_picks_filter_keeps_the_picked_apps_and_counts_them() {
    let snapshot = picked_snapshot();
    let off = shown(&snapshot, &query());
    assert!(snapshot.has_picks());
    assert!(off.listing.counts.picks_offered);
    assert_eq!(off.listing.counts.picks, 2);
    assert_eq!(names(&snapshot, &off).len(), 3);
    let on = shown(&snapshot, &picks_only());
    assert_eq!(names(&snapshot, &on), ["Network 000", "Network 002"]);
    // Together with Free: the picked apps that declare a free license.
    let mut both = picks_only();
    Refine::FreeOnly(true).apply(&mut both);
    assert_eq!(names(&snapshot, &shown(&snapshot, &both)).len(), 2);
}

#[test]
fn the_picks_switch_is_there_only_while_the_snapshot_holds_a_pick() {
    for level in [Level::Basic, Level::Advanced] {
        for tag in ["en", "fr"] {
            let none = test_licensed_snapshot(&[GPL, GPL]);
            assert!(!none.has_picks());
            let bar_none = bar(tag, level, &shown(&none, &query()));
            assert!(bar_none.picks.is_none(), "{tag} {level:?}: nothing picked");
            let snapshot = picked_snapshot();
            let off = bar(tag, level, &shown(&snapshot, &query()));
            let tool = off.picks.as_ref().expect("picks exist");
            let (label, about) = match tag {
                "fr" => (
                    "Choix de Hyprnux",
                    "Une recommandation de l’équipe Hyprnux, rien de plus",
                ),
                _ => (
                    "Hyprnux picks",
                    "A recommendation from the Hyprnux team, nothing more",
                ),
            };
            assert_eq!((tool.label.as_str(), tool.about.as_str()), (label, about));
            assert!(!tool.on && off.chips.is_empty() && off.active == 0);
        }
    }
}

#[test]
fn the_picks_filter_on_has_a_removable_chip_and_counts_in_the_filters_badge() {
    let snapshot = picked_snapshot();
    for (tag, label) in [("en", "Hyprnux picks"), ("fr", "Choix de Hyprnux")] {
        let on = shown(&snapshot, &picks_only());
        let bar = bar(tag, Level::Basic, &on);
        assert!(bar.picks.as_ref().is_some_and(|tool| tool.on), "{tag}");
        assert_eq!(bar.active, 1, "{tag}");
        assert_eq!(bar.chips.len(), 1, "{tag}");
        assert_eq!(bar.chips[0].1, label, "{tag}");
        // The chip's change takes the filter off, and only it.
        let mut list = picks_only();
        Refine::FreeOnly(true).apply(&mut list);
        bar.chips[0].0.apply(&mut list);
        assert!(!list.filters.picks_only && list.filters.free_only, "{tag}");
        let mut widened = picks_only();
        Refine::Remove(FilterKind::Picks).apply(&mut widened);
        assert!(widened.filters.is_empty(), "{tag}");
        // Taking it off is offered, with what that gives: all 3 apps.
        assert_eq!(on.listing.widen.len(), 1, "{tag}");
        assert_eq!(on.listing.widen[0].results, 3, "{tag}");
        let (change, text) = &bar.no_match.widen[0];
        assert_eq!(*change, Refine::Remove(FilterKind::Picks), "{tag}");
        assert!(text.contains(label), "{tag}: {text}");
    }
}

#[test]
fn add_a_filter_counts_the_picks_while_they_are_offered_and_off() {
    let mut snapshot = picked_snapshot();
    let search = |snapshot: &Snapshot, list: &ListQuery| {
        let listing = Shown::of(snapshot, Category::Internet, list).listing;
        let basis = Basis {
            context: Context::Search,
            query: list,
            counts: &listing.counts,
            widen: &listing.widen,
        };
        Bar::new(
            &I18n::builtin_for("en"),
            Level::Basic,
            basis,
            Open::default(),
        )
        .add
    };
    // Free on, the picks still off: another filter can be added.
    assert_eq!(
        search(&snapshot, &free_only()).as_deref(),
        Some("Add a filter")
    );
    // Both on: nothing left to add.
    let mut both = free_only();
    Refine::PicksOnly(true).apply(&mut both);
    assert_eq!(search(&snapshot, &both), None);
    // No pick in the snapshot: Free was the only filter, as before.
    snapshot
        .items
        .iter_mut()
        .for_each(|item| item.endorsement = None);
    assert_eq!(search(&snapshot, &free_only()), None);
}
