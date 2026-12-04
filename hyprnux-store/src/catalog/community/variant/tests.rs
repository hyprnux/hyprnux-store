use super::*;
use crate::aur::archive;
use crate::aur::fixture::{self, entry};
use crate::catalog::PackageKey;

/// An archive entry for `name` whose upstream is `url` (`None`: no URL).
fn at(name: &str, url: Option<&str>) -> String {
    let url = match url {
        Some(url) => format!(r#""{url}""#),
        None => "null".to_string(),
    };
    entry(name, name).replace(
        &format!(r#""URL":"https://example.org/{name}""#),
        &format!(r#""URL":{url}"#),
    )
}

fn packages(entries: &[String]) -> Vec<AurPackage> {
    let read = archive::read(&fixture::archive(entries)).unwrap();
    assert_eq!(read.dropped, 0);
    read.packages
}

/// The groups of `entries`, as package names.
fn groups(entries: &[String]) -> Vec<Vec<String>> {
    group(packages(entries))
        .into_iter()
        .map(|items| {
            items
                .into_iter()
                .map(|(kind, package)| {
                    assert_eq!(kind, kind_of(package.name.as_str()));
                    package.name.to_string()
                })
                .collect()
        })
        .collect()
}

const UP: Option<&str> = Some("https://github.com/author/foo");

#[test]
fn the_kind_is_the_suffix() {
    assert_eq!(split("foo"), Some(("foo", VariantKind::Build)));
    assert_eq!(split("foo-bin"), Some(("foo", VariantKind::Binary)));
    assert_eq!(split("foo-git"), Some(("foo", VariantKind::Nightly)));
    // One suffix only, and never an empty stem.
    assert_eq!(split("foo-git-bin"), Some(("foo-git", VariantKind::Binary)));
    assert_eq!(split("-bin"), Some(("-bin", VariantKind::Build)));
    assert_eq!(
        split("foo-nightly"),
        Some(("foo-nightly", VariantKind::Build))
    );
    // Other version-control suffixes never group, whatever comes after.
    for name in ["foo-hg", "foo-svn", "foo-bzr", "foo-fossil", "foo-hg-bin"] {
        assert_eq!(split(name), None, "{name}");
    }
    assert_eq!(kind_of("foo-hg"), VariantKind::Build);
    assert_eq!(kind_of("foo-hg-bin"), VariantKind::Binary);
}

#[test]
fn upstreams_compare_without_case_port_slash_or_dot_git() {
    let same = [
        "https://github.com/author/foo",
        "HTTPS://GitHub.com/author/foo/",
        "https://github.com:443/author/foo.git",
        "https://github.com/author/foo.git/",
    ];
    for url in same {
        assert_eq!(
            normalized_upstream(url).as_deref(),
            Some("https://github.com/author/foo"),
            "{url}"
        );
    }
    // The path keeps its case, the scheme stays apart, the query counts.
    let other = [
        "https://github.com/Author/foo",
        "http://github.com/author/foo",
        "https://github.com/author/foo?tab=readme",
        "https://github.com/author/foobar",
    ];
    for url in other {
        assert_ne!(
            normalized_upstream(url).as_deref(),
            Some("https://github.com/author/foo"),
            "{url}"
        );
    }
    assert_eq!(normalized_upstream(""), None);
    assert_eq!(normalized_upstream("https://"), None);
    assert_eq!(normalized_upstream("ftp://github.com/author/foo"), None);
}

#[test]
fn one_stem_and_one_upstream_is_one_item() {
    assert_eq!(
        groups(&[at("foo-git", UP), at("foo", UP), at("foo-bin", UP)]),
        [["foo", "foo-bin", "foo-git"]]
    );
}

#[test]
fn another_upstream_keeps_a_variant_apart() {
    assert_eq!(
        groups(&[
            at("foo", UP),
            at("foo-bin", Some("https://example.com/someone-else/foo")),
        ]),
        [vec!["foo"], vec!["foo-bin"]]
    );
}

#[test]
fn a_missing_upstream_on_either_side_never_groups() {
    assert_eq!(
        groups(&[at("foo", UP), at("foo-bin", None)]),
        [vec!["foo"], vec!["foo-bin"]]
    );
    assert_eq!(
        groups(&[at("foo", None), at("foo-git", UP)]),
        [vec!["foo"], vec!["foo-git"]]
    );
    assert_eq!(
        groups(&[at("foo", None), at("foo-bin", None)]),
        [vec!["foo"], vec!["foo-bin"]]
    );
}

#[test]
fn the_name_alone_never_groups_other_vcs_packages() {
    assert_eq!(
        groups(&[at("foo", UP), at("foo-hg", UP), at("foo-hg-bin", UP)]),
        [vec!["foo"], vec!["foo-hg"], vec!["foo-hg-bin"]]
    );
}

#[test]
fn two_variants_group_without_a_plain_package() {
    assert_eq!(
        groups(&[at("foo-git", UP), at("foo-bin", UP)]),
        [["foo-bin", "foo-git"]]
    );
}

#[test]
fn a_stem_parts_by_upstream_whatever_the_archive_order() {
    let other = Some("https://example.com/fork/foo");
    let entries = [
        at("foo", other),
        at("foo-bin", UP),
        at("foo-git", UP),
        at("bar", UP),
    ];
    let want = [vec!["bar"], vec!["foo"], vec!["foo-bin", "foo-git"]];
    assert_eq!(groups(&entries), want);
    let mut reversed = entries.to_vec();
    reversed.reverse();
    assert_eq!(groups(&reversed), want);
}

/// The entry of one group of `entries`, which must form exactly one.
fn entry_of(entries: &[String]) -> AurEntry {
    let mut items = group(packages(entries));
    assert_eq!(items.len(), 1);
    AurEntry::new(items.remove(0))
}

fn chosen(choice: Choice<'_>) -> (VariantKind, String) {
    match choice {
        Choice::Variant(variant) => match &variant.offering.key {
            PackageKey::Aur { name } => (variant.kind, name.to_string()),
            other => panic!("not an AUR key: {other:?}"),
        },
        Choice::Ask(kinds) => panic!("asked {kinds:?}"),
    }
}

#[test]
fn the_preferred_variant_is_installed_when_the_item_has_it() {
    let entry = entry_of(&[at("foo", UP), at("foo-bin", UP), at("foo-git", UP)]);
    assert_eq!(
        chosen(install_choice(&entry, VariantKind::Binary)),
        (VariantKind::Binary, "foo-bin".to_string())
    );
    assert_eq!(
        chosen(install_choice(&entry, VariantKind::Build)),
        (VariantKind::Build, "foo".to_string())
    );
    assert_eq!(
        chosen(install_choice(&entry, VariantKind::Nightly)),
        (VariantKind::Nightly, "foo-git".to_string())
    );
}

#[test]
fn without_the_preferred_variant_it_asks_never_refuses() {
    let entry = entry_of(&[at("foo-git", UP), at("foo", UP)]);
    assert_eq!(
        install_choice(&entry, VariantKind::Binary),
        Choice::Ask(vec![VariantKind::Build, VariantKind::Nightly])
    );
}

#[test]
fn a_single_variant_is_installed_without_asking() {
    for (name, kind) in [
        ("foo", VariantKind::Build),
        ("foo-git", VariantKind::Nightly),
        ("foo-hg", VariantKind::Build),
    ] {
        let entry = entry_of(&[at(name, UP)]);
        for preferred in [
            VariantKind::Build,
            VariantKind::Binary,
            VariantKind::Nightly,
        ] {
            assert_eq!(
                chosen(install_choice(&entry, preferred)),
                (kind, name.to_string()),
                "{name}, {preferred:?}"
            );
        }
    }
}
