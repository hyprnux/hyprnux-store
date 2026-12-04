use super::*;
use crate::aur::archive;
use crate::aur::fixture::{self, entry};
use crate::catalog::listing::Context;

fn community(entries: &[String]) -> Community {
    let read = archive::read(&fixture::archive(entries)).unwrap();
    Community::build(read, &"en".parse().unwrap())
}

#[test]
fn each_package_is_an_app_that_offers_nothing_to_install() {
    let orphan =
        entry("lonely", "Alone").replace(r#""Maintainer":"alice""#, r#""Maintainer":null"#);
    let flagged = entry("stale", "Old").replace(r#""OutOfDate":null"#, r#""OutOfDate":1690000000"#);
    let community = community(&[entry("aurpaint", "Paint"), orphan, flagged]);
    let names: Vec<&str> = community
        .items
        .iter()
        .map(|item| item.name.as_str())
        .collect();
    assert_eq!(names, ["aurpaint", "lonely", "stale"]);
    for item in &community.items {
        assert!(item.is_community());
        assert_eq!(item.kind, Kind::Application);
        assert!(!item.installed);
        assert!(item.stock_icon.is_none() && item.cached_icons.is_none());
        assert!(item.categories.is_empty(), "never in a category");
        assert_eq!(item.sources[0].source, SourceId::Aur);
        assert!(matches!(&item.id, DocId::Package(PackageKey::Aur { .. })));
        assert_eq!(
            community.item(&item.id).map(|found| &found.name),
            Some(&item.name)
        );
    }
    let facts = |at: usize| community.items[at].aur.as_deref().unwrap();
    assert_eq!(facts(0).maintainer.as_deref(), Some("alice"));
    assert_eq!(facts(0).votes, 42);
    assert_eq!(facts(0).popularity_milli, 1250);
    assert_eq!(
        facts(0).upstream.as_deref(),
        Some("https://example.org/aurpaint")
    );
    assert_eq!(facts(1).maintainer, None);
    assert_eq!(facts(2).out_of_date, Some(1_690_000_000));
    assert_eq!(community.items[0].summary, "Paint");
    assert_eq!(community.items[0].updated_at, Some(1_700_000_000));
}

#[test]
fn a_name_given_twice_is_one_item_and_dropped_entries_are_counted() {
    let community = community(&[
        entry("twin", "first"),
        entry("twin", "second"),
        "42".to_string(),
    ]);
    assert_eq!(community.items.len(), 1);
    assert_eq!(community.dropped, 1);
}

#[test]
fn a_search_finds_by_name_description_and_keyword() {
    let community = community(&[
        entry("aurpaint", "Paint program"),
        entry("aurnotes", "Take notes"),
    ]);
    let list = ListQuery::new(Context::Search);
    let names = |query: &str| -> Vec<String> {
        community
            .find(query, &list, 10, &Default::default())
            .into_iter()
            .map(|at| community.items[at].name.clone())
            .collect()
    };
    assert_eq!(names("aurpaint"), ["aurpaint"]);
    assert_eq!(names("notes"), ["aurnotes"]);
    // Both carry the fixture's keyword.
    assert_eq!(names("drawing").len(), 2);
    assert!(names("nothing-like-it").is_empty());
    assert_eq!(
        community
            .find("drawing", &list, 1, &Default::default())
            .len(),
        1,
        "the limit holds"
    );
}

/// An archive entry for `name` described as `description`, whose upstream
/// is `url`.
fn at(name: &str, description: &str, url: &str) -> String {
    entry(name, description).replace(
        &format!(r#""URL":"https://example.org/{name}""#),
        &format!(r#""URL":"{url}""#),
    )
}

#[test]
fn the_variants_of_one_software_are_one_item_named_after_its_build() {
    let up = "https://github.com/author/foo";
    let community = community(&[
        at("foo-bin", "Foo, prebuilt", up),
        at("foo-git", "Foo, from git", &format!("{up}.git")),
        at("foo", "Foo", &format!("{up}/")),
        at("foo-nightly", "Another one", up),
    ]);
    let names: Vec<&str> = community
        .items
        .iter()
        .map(|item| item.name.as_str())
        .collect();
    assert_eq!(names, ["foo", "foo-nightly"]);
    let item = &community.items[0];
    assert_eq!(item.summary, "Foo");
    let Entry::Aur(aur) = &item.entry else {
        panic!("not an AUR entry: {:?}", item.entry)
    };
    let kinds: Vec<(VariantKind, String)> = aur
        .variants()
        .map(|variant| {
            (
                variant.kind,
                variant
                    .offering
                    .listing
                    .summary
                    .get(&"en".parse().unwrap())
                    .cloned()
                    .unwrap(),
            )
        })
        .collect();
    assert_eq!(
        kinds,
        [
            (VariantKind::Build, "Foo".to_string()),
            (VariantKind::Binary, "Foo, prebuilt".to_string()),
            (VariantKind::Nightly, "Foo, from git".to_string()),
        ]
    );
    assert_eq!(item.entry.offerings().len(), 3);
    assert_eq!(item.aur.as_deref(), Some(aur.lead().facts));
    // Each package's id opens the one page.
    for name in ["foo", "foo-bin", "foo-git"] {
        let id = DocId::Package(PackageKey::Aur {
            name: name.parse().unwrap(),
        });
        assert_eq!(community.item(&id).map(|found| &found.id), Some(&item.id));
    }
}

#[test]
fn without_a_build_the_binary_names_the_page() {
    let up = "https://github.com/author/foo";
    let community = community(&[at("foo-git", "From git", up), at("foo-bin", "Prebuilt", up)]);
    assert_eq!(community.items.len(), 1);
    assert_eq!(community.items[0].name, "foo-bin");
    assert_eq!(community.items[0].summary, "Prebuilt");
}

#[test]
fn a_grouped_item_is_found_by_any_of_its_package_names() {
    let up = "https://github.com/author/foo";
    let community = community(&[
        at("foo", "Foo", up),
        at("foo-bin", "Foo, prebuilt", up),
        at("foo-git", "Foo, from git", up),
        entry("aurnotes", "Take notes"),
    ]);
    let list = ListQuery::new(Context::Search);
    for query in ["foo", "foo-bin", "foo-git"] {
        let found: Vec<&str> = community
            .find(query, &list, 10, &Default::default())
            .into_iter()
            .map(|at| community.items[at].name.as_str())
            .collect();
        assert_eq!(found, ["foo"], "{query}");
    }
}

#[test]
fn each_package_of_a_grouped_item_keeps_its_own_facts() {
    let up = "https://github.com/author/foo";
    let bin = at("foo-bin", "Prebuilt", up)
        .replace(
            r#""PackageBase":"foo-bin""#,
            r#""PackageBase":"foo-binaries""#,
        )
        .replace(r#""Maintainer":"alice""#, r#""Maintainer":"carol""#)
        .replace(r#""Version":"1.2.3-1""#, r#""Version":"1.3.0-2""#)
        .replace(
            r#""LastModified":1700000000"#,
            r#""LastModified":1710000000"#,
        );
    let community = community(&[at("foo", "Foo", up), bin]);
    assert_eq!(community.items.len(), 1);
    let package = |name: &str| community.package(&name.parse().unwrap()).unwrap();
    let foo = package("foo");
    assert_eq!(foo.kind, VariantKind::Build);
    assert_eq!(foo.facts.base.as_str(), "foo");
    assert_eq!(foo.facts.maintainer.as_deref(), Some("alice"));
    assert_eq!(foo.facts.last_modified, 1_700_000_000);
    let bin = package("foo-bin");
    assert_eq!(bin.kind, VariantKind::Binary);
    assert_eq!(bin.facts.base.as_str(), "foo-binaries");
    assert_eq!(bin.facts.maintainer.as_deref(), Some("carol"));
    assert_eq!(bin.facts.last_modified, 1_710_000_000);
    assert_eq!(
        bin.offering.status,
        Status::Available {
            version: "1.3.0-2".to_string()
        }
    );
    // The page shows the first variant's facts and the newest change.
    assert_eq!(community.items[0].aur.as_deref(), Some(foo.facts));
    assert_eq!(community.items[0].updated_at, Some(1_710_000_000));
    assert!(community.package(&"foo-git".parse().unwrap()).is_none());
}

/// A community item is classified, not given its reason: no
/// catalog identity maps it, so it is a community app; mapped to one, the
/// same rule would make it no app.
#[test]
fn a_community_item_is_an_unmapped_aur_package() {
    let community = classification();
    assert_eq!(
        (community.kind, community.reason),
        (
            Kind::Application,
            crate::catalog::classify::Reason::UnmappedCommunityPackage
        )
    );
    let mapped = classify(&Signals::community(true));
    assert_eq!(
        (mapped.kind, mapped.reason),
        (
            Kind::System,
            crate::catalog::classify::Reason::OtherSystemComponent
        )
    );
}
