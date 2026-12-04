//! Community updates from fixtures: the installed list, the archive's
//! versions and the store's own list, never pacman or the network.

use std::collections::BTreeMap;

use super::*;
use crate::backend::types::{InstallReason, InstalledPackage};
use crate::sources::updates::store_installs::{Change, Install};
use crate::state_dir::StateDir;
use crate::test_support::Scratch;

/// Installed, with nothing known of where it came from.
fn installed(name: &str, version: &str) -> ForeignPackage {
    ForeignPackage::bare(InstalledPackage {
        name: name.parse().unwrap(),
        version: version.to_string(),
        source: SourceId::Pacman,
        kind: PackageKind::Unknown,
        reason: InstallReason::Explicit,
        origin: Origin::Local,
    })
}

/// Installed from the base `base` at `date`.
fn installed_from(name: &str, version: &str, base: &str, date: Option<u64>) -> ForeignPackage {
    ForeignPackage {
        base: Some(base.parse().unwrap()),
        install_date: date,
        ..installed(name, version)
    }
}

/// The archive, each name its own base, first submitted at 500.
fn archive(entries: &[(&str, &str)]) -> BTreeMap<PackageName, Published> {
    entries
        .iter()
        .map(|(name, version)| {
            let name: PackageName = name.parse().unwrap();
            let published = Published {
                version: version.to_string(),
                base: name.clone(),
                first_submitted: 500,
            };
            (name, published)
        })
        .collect()
}

/// The store's list, holding `entries`, as a sandbox file read back.
fn installs(scratch: &Scratch, entries: &[(&str, &str)]) -> StoreInstalls {
    let state = StateDir::Sandbox(scratch.path().join("state"));
    StoreInstalls::record(
        &state,
        &Change::Installed(
            entries
                .iter()
                .map(|(name, version)| Install::for_test(name, version))
                .collect(),
        ),
    )
    .unwrap();
    StoreInstalls::read(&state)
}

fn names(found: &CommunityFound) -> Vec<(&str, bool)> {
    found
        .updates
        .iter()
        .map(|line| (line.update.name.as_str(), line.is_store()))
        .collect()
}

#[test]
fn what_the_local_database_says_makes_each_line_s_provenance() {
    let scratch = Scratch::new("community-provenance");
    let foreign = [
        // Its own base, installed after the recipe was first submitted.
        installed_from("zqxpaint", "1.0-1", "zqxpaint", Some(1_000)),
        // Built from another recipe.
        installed_from("zqxtool", "1.0-1", "zqxother", Some(1_000)),
        // Installed before the recipe was first submitted: created again.
        installed_from("zqxedit", "1.0-1", "zqxedit", Some(100)),
        // No install date.
        installed_from("zqxview", "1.0-1", "zqxview", None),
        // Nothing known.
        installed("zqxbare", "1.0-1"),
        // The store's own, whatever the local database says.
        installed_from("zqxmine", "1.0-1", "zqxother", None),
    ];
    let archive = archive(&[
        ("zqxpaint", "1.1-1"),
        ("zqxtool", "1.1-1"),
        ("zqxedit", "1.1-1"),
        ("zqxview", "1.1-1"),
        ("zqxbare", "1.1-1"),
        ("zqxmine", "1.1-1"),
    ]);
    let installs = installs(&scratch, &[("zqxmine", "1.0-1")]);
    let found = find(&foreign, |name| archive.get(name).cloned(), &installs);
    let provenances: Vec<(&str, Provenance)> = found
        .updates
        .iter()
        .map(|line| (line.update.name.as_str(), line.provenance))
        .collect();
    assert_eq!(
        provenances,
        [
            ("zqxbare", Provenance::Excluded(Exclusion::OtherRecipe)),
            ("zqxedit", Provenance::Excluded(Exclusion::Recreated)),
            ("zqxmine", Provenance::Store),
            ("zqxpaint", Provenance::Elsewhere),
            ("zqxtool", Provenance::Excluded(Exclusion::OtherRecipe)),
            ("zqxview", Provenance::Excluded(Exclusion::Unknown)),
        ]
    );
    // What the local database says is kept on the line, for the prepare's
    // check of the moment.
    let paint = &found.updates[3];
    assert_eq!(
        paint.local_base.as_ref().map(PackageName::as_str),
        Some("zqxpaint")
    );
    assert_eq!(paint.install_date, Some(1_000));
    assert!(paint.in_group() && !paint.is_store() && !paint.excluded());
    assert_eq!(paint.provenance.caution(), Some(Caution::Elsewhere));
    assert_eq!(found.updates[2].provenance.caution(), None);
    assert_eq!(
        found.updates[0].provenance.caution(),
        Some(Caution::Excluded(Exclusion::OtherRecipe))
    );
}

#[test]
fn a_newer_archive_version_is_an_update_and_marks_what_the_store_installed() {
    let scratch = Scratch::new("community-find");
    let foreign = [
        installed("zqxpaint", "1.0-1"),
        installed("zqxtool-bin", "2.0-1"),
        installed("zqxsame", "3.0-1"),
        installed("zqxahead", "5.0-1"),
        installed("zqxgone", "1.0-1"),
        installed("zqxedit-git", "r10.abc-1"),
        installed("zqxold-hg", "1-1"),
        installed("zqxepoch", "9.0-1"),
        installed("zqxalpha", "1.0-1"),
        installed("zqxrel", "1.0-1"),
    ];
    let archive = archive(&[
        ("zqxpaint", "1.1-1"),
        ("zqxtool-bin", "2.0-2"),
        ("zqxsame", "3.0-1"),
        ("zqxahead", "4.0-1"),
        ("zqxedit-git", "r1.def-1"),
        ("zqxold-hg", "2-1"),
        ("zqxepoch", "1:1.0-1"),
        ("zqxalpha", "1.0a-1"),
        ("zqxrel", "1.0-1.1"),
    ]);
    // The store installed zqxpaint at the version installed now, and
    // zqxtool-bin at another one.
    let installs = installs(&scratch, &[("zqxpaint", "1.0-1"), ("zqxtool-bin", "1.9-1")]);
    let found = find(&foreign, |name| archive.get(name).cloned(), &installs);
    assert_eq!(
        names(&found),
        [
            ("zqxepoch", false),
            ("zqxpaint", true),
            ("zqxrel", false),
            ("zqxtool-bin", false)
        ]
    );
    // pacman's vercmp: an epoch wins, `1.0a` is older than `1.0`, a
    // release is compared.
    let paint = &found.updates[1].update;
    assert_eq!((paint.from.as_str(), paint.to.as_str()), ("1.0-1", "1.1-1"));
    assert_eq!(paint.source, SourceId::Aur);
    assert_eq!(paint.origin, Origin::Local);
    // Development versions are listed apart, at their installed version,
    // never compared.
    assert_eq!(
        found.unverifiable,
        [
            DevLine {
                name: "zqxedit-git".parse().unwrap(),
                version: "r10.abc-1".into(),
            },
            DevLine {
                name: "zqxold-hg".parse().unwrap(),
                version: "1-1".into(),
            },
        ]
    );
}

#[test]
fn an_empty_store_list_marks_nothing() {
    let foreign = [installed("zqxpaint", "1.0-1")];
    let archive = archive(&[("zqxpaint", "1.1-1")]);
    let found = find(
        &foreign,
        |name| archive.get(name).cloned(),
        &StoreInstalls::default(),
    );
    assert_eq!(names(&found), [("zqxpaint", false)]);
}

#[test]
fn no_archive_lists_nothing() {
    let foreign = [
        installed("zqxpaint", "1.0-1"),
        installed("zqxedit-git", "1-1"),
    ];
    let found = find(&foreign, |_| None, &StoreInstalls::default());
    assert_eq!(found, CommunityFound::default());
}

// ------------------------------------------------------------- provenance

/// `provenance` for a package installed at 1_000 whose AUR package was first
/// submitted at `first_submitted`, built here from `local_base` (the AUR's
/// base is `zqxpaint`).
fn provenance_of(
    held_by_store: bool,
    in_sync_repo: bool,
    local_base: Option<&str>,
    install_date: Option<u64>,
    first_submitted: u64,
) -> Provenance {
    let local_base = local_base.map(|base| base.parse::<PackageName>().unwrap());
    let aur_base: PackageName = "zqxpaint".parse().unwrap();
    provenance(
        held_by_store,
        in_sync_repo,
        &Claim {
            local_base: local_base.as_ref(),
            install_date,
            aur_base: &aur_base,
            first_submitted,
        },
    )
}

#[test]
fn only_the_same_recipe_that_already_existed_at_install_time_is_eligible() {
    let elsewhere = |base, date, submitted| provenance_of(false, false, base, date, submitted);
    // Condition 2 and 3 hold: eligible, also when submitted the very second
    // of the install.
    assert_eq!(
        elsewhere(Some("zqxpaint"), Some(1_000), 500),
        Provenance::Elsewhere
    );
    assert_eq!(
        elsewhere(Some("zqxpaint"), Some(1_000), 1_000),
        Provenance::Elsewhere
    );
    // The recipe was created again after the install.
    assert_eq!(
        elsewhere(Some("zqxpaint"), Some(1_000), 1_001),
        Provenance::Excluded(Exclusion::Recreated)
    );
    // Another base, or none.
    assert_eq!(
        elsewhere(Some("zqxother"), Some(1_000), 500),
        Provenance::Excluded(Exclusion::OtherRecipe)
    );
    assert_eq!(
        elsewhere(None, Some(1_000), 500),
        Provenance::Excluded(Exclusion::OtherRecipe)
    );
    // The base is checked first: a namesake recreated later is still another
    // recipe.
    assert_eq!(
        elsewhere(Some("zqxother"), Some(1_000), 2_000),
        Provenance::Excluded(Exclusion::OtherRecipe)
    );
    // No install date: the two cannot be compared.
    assert_eq!(
        elsewhere(Some("zqxpaint"), None, 500),
        Provenance::Excluded(Exclusion::Unknown)
    );
}

#[test]
fn a_name_a_repository_lists_is_never_eligible() {
    for held in [false, true] {
        assert_eq!(
            provenance_of(held, true, Some("zqxpaint"), Some(1_000), 500),
            Provenance::Excluded(Exclusion::SyncRepo)
        );
    }
}

#[test]
fn what_the_store_installed_stays_the_stores_whatever_the_dates() {
    // As « Tout » takes it today: the registry's word, nothing else.
    assert_eq!(
        provenance_of(true, false, None, None, 9_999),
        Provenance::Store
    );
    assert_eq!(
        provenance_of(true, false, Some("zqxother"), Some(1_000), 2_000),
        Provenance::Store
    );
}
