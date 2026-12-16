//! The window's check of the AUR's archive through `update`: which
//! detections start one (and only one), what the window shows meanwhile,
//! and the archive it keeps reaching the app page through the builder's
//! inotify watch.
//!
//! Nothing here reaches the network or runs a process: the checker is
//! `FakeChecker` (it counts its starts, and keeps a fixture archive in a
//! sandbox cache when a test says so), never `SystemChecker`.

use std::sync::mpsc;
use std::time::Duration;

use super::action_tests::Bench;
use super::*;
use crate::aur::check::{End, FakeChecker, Shown};
use crate::aur::fixture::{archive, entry, keep};
use crate::backend::registry::RegistryError;
use crate::cache_dir::CacheDir;
use crate::catalog::community::VariantKind;
use crate::catalog::PackageKey;
use crate::config::{EffectiveConfig, LockState, Problems, StoreConfig};
use crate::test_support::Scratch;
use crate::ui::browsing::Move;

const GUARD: Duration = Duration::from_secs(20);

/// A detection whose settings show the AUR's apps read only (`browse`) and
/// turn the AUR on (`enabled`, which shows them and installs from them).
fn detected(browse: bool, enabled: bool) -> Message {
    detected_under(browse, enabled, LockState::Free)
}

/// The same, under `locks`.
fn detected_under(browse: bool, enabled: bool, locks: LockState) -> Message {
    let mut config = StoreConfig::default();
    config.sources.aur.browse = browse;
    config.sources.aur.enabled = enabled;
    Message::SourcesUpdated(Arc::new(SourcesUpdate {
        config: Arc::new(EffectiveConfig {
            config,
            locks,
            problems: Problems::default(),
        }),
        config_followed: true,
        sources: Err(RegistryError::Duplicate(SourceId::Pacman)),
    }))
}

/// A window over the sandbox `cache`, whose checks `checker` runs.
fn window(cache: &CacheDir, checker: &Arc<FakeChecker>) -> Bench {
    let (mut bench, _script) = Bench::scripted();
    bench.app.aur = Arc::new(AurSource::of(cache.clone()));
    bench.app.catalogue =
        Catalogue::with(Arc::clone(checker) as Arc<dyn crate::aur::check::Checker>);
    bench
}

/// A kept archive no catalog will read, and one the catalog refused.
const LOST: Shown = Shown::Failed {
    offline: false,
    cause: "catalog",
};
const UNREAD: Shown = Shown::Failed {
    offline: false,
    cause: "unread",
};

/// The AUR turned on in a window that keeps its catalog (the detections
/// here find no pacman): its check runs.
fn checking(label: &str) -> (Scratch, Arc<FakeChecker>, Bench) {
    let (scratch, cache) = sandbox(label);
    let checker = Arc::new(FakeChecker::holding());
    let mut bench = window(&cache, &checker);
    let planner = bench.app.planner.clone();
    let catalog = std::mem::take(&mut bench.app.catalog);
    bench.send(detected(true, true));
    bench.app.planner = planner;
    bench.app.catalog = catalog;
    assert_eq!(checker.count(), 1);
    (scratch, checker, bench)
}

/// The bench's catalog, as a builder that read the archive and refused it
/// (`refused`), or listed it, sends it.
fn rebuilt(refused: bool) -> CatalogState {
    let snapshot = crate::ui::test_snapshot("en").with_aur_refused(refused);
    let snapshot = if refused {
        snapshot
    } else {
        let read = crate::aur::archive::read(&archive(&[entry("aurpaint", "Paint")])).unwrap();
        let community = crate::catalog::community::Community::build(read, &"en".parse().unwrap());
        snapshot.with_community(Some(Arc::new(community)))
    };
    CatalogState::Ready(Arc::new(snapshot))
}

fn sandbox(label: &str) -> (Scratch, CacheDir) {
    let scratch = Scratch::new(label);
    let cache = CacheDir::Sandbox(scratch.path().join("cache"));
    (scratch, cache)
}

/// `names`, one software: the same upstream.
fn variants(names: &[&str]) -> Vec<u8> {
    let entries: Vec<String> = names
        .iter()
        .map(|name| {
            entry(name, "Foo, a drawing program").replace(
                &format!(r#""URL":"https://example.org/{name}""#),
                r#""URL":"https://example.org/foo""#,
            )
        })
        .collect();
    archive(&entries)
}

/// The builder the window runs, over a pacman sandbox and the bench's
/// cache, showing the AUR: its first snapshot taken (no archive yet).
fn builder(
    label: &str,
    bench: &Bench,
) -> (
    crate::test_support::PacmanSandbox,
    SnapshotHandle,
    mpsc::Receiver<Arc<Snapshot>>,
) {
    use crate::backend::pacman::backend::probe;
    use crate::catalog::editorial::EditorialSource;
    use crate::test_support::{catalog_root, conf_dump_all, pacman_sandbox, TestPkg};

    let pacman = pacman_sandbox(
        label,
        &[("extra", &[TestPkg::sync("gimp", "3.0-1", "Image editor")])],
        &[],
    );
    let backend = probe(
        pacman.root.clone(),
        Ok(pacman.runtime()),
        conf_dump_all(&["extra"]),
    )
    .unwrap();
    let (sent, snapshots) = mpsc::channel();
    let handle = snapshot::spawn(
        backend,
        Arc::new(AppStreamSource::qa(catalog_root().swcatalog_xml_dir())),
        Arc::new(EditorialSource::system(&pacman.root)),
        Arc::clone(&bench.app.aur),
        "en".parse().unwrap(),
        move |snapshot| sent.send(snapshot).is_ok(),
    )
    .unwrap();
    handle.set_browse(true);
    let first = snapshots.recv_timeout(GUARD).expect("a first snapshot");
    assert!(first.community.is_none(), "no archive yet");
    (pacman, handle, snapshots)
}

fn shown(bench: &Bench) -> Shown {
    bench.app.catalogue.shown()
}

#[test]
fn turning_the_aur_on_starts_exactly_one_check() {
    let (_scratch, cache) = sandbox("catalogue-on");
    let checker = Arc::new(FakeChecker::holding());
    let mut bench = window(&cache, &checker);
    bench.send(detected(false, false));
    assert_eq!(checker.count(), 0, "off: none");
    assert_eq!(shown(&bench), Shown::Quiet);

    bench.send(detected(true, true));
    assert_eq!(checker.count(), 1);
    assert_eq!(shown(&bench), Shown::Loading);
    // Another change of the settings, « Réessayer », or off and on again
    // while it runs: still that one.
    bench.send(detected(true, true));
    bench.send(Message::Catalogue(CatalogueMsg::Retry));
    bench.send(detected(false, false));
    bench.send(detected(true, true));
    assert_eq!(checker.count(), 1);

    // It ends kept, but these detections found no pacman: the catalog is
    // gone and nothing will read the archive. The failure, not loading.
    checker.finish(End::Kept);
    bench.send(Message::Catalogue(CatalogueMsg::Checked(End::Kept)));
    assert_eq!(shown(&bench), LOST);
    // On already: no new check.
    bench.send(detected(true, true));
    assert_eq!(checker.count(), 1);
}

#[test]
fn startup_checks_only_with_the_aur_on_and_no_archive_kept() {
    // On, nothing kept: one check.
    let (_scratch, cache) = sandbox("catalogue-startup");
    let checker = Arc::new(FakeChecker::holding());
    let mut bench = window(&cache, &checker);
    bench.send(detected(true, false));
    assert_eq!(checker.count(), 1);

    // On, an archive kept: none.
    let (_scratch, cache) = sandbox("catalogue-startup-kept");
    keep(&cache, &archive(&[entry("aurpaint", "Paint")]));
    let checker = Arc::new(FakeChecker::holding());
    let mut bench = window(&cache, &checker);
    bench.send(detected(true, true));
    assert_eq!(checker.count(), 0);
    assert_eq!(shown(&bench), Shown::Quiet);

    // Off: none, and the cache is not even looked at.
    let checker = Arc::new(FakeChecker::holding());
    let mut bench = window(&CacheDir::Refuse, &checker);
    bench.send(detected(false, false));
    assert_eq!(checker.count(), 0);
}

/// Turning the AUR on (`enabled`) starts the check as `browse` does, with
/// `browse` off the whole time; turning it off, `browse` still off, shows
/// nothing and starts none; on again, a new one. No timer, no polling: each
/// is a detection.
#[test]
fn enabled_alone_starts_the_check_and_turning_it_off_takes_the_state_away() {
    let (_scratch, cache) = sandbox("catalogue-enabled");
    let checker = Arc::new(FakeChecker::holding());
    let mut bench = window(&cache, &checker);
    bench.send(detected(false, false));
    assert_eq!(checker.count(), 0);
    assert_eq!(shown(&bench), Shown::Quiet);
    assert!(bench.app.consent.aur_browse().is_none());

    bench.send(detected(false, true));
    assert_eq!(checker.count(), 1);
    assert_eq!(shown(&bench), Shown::Loading);
    assert!(
        bench.app.consent.aur_browse().is_some(),
        "the archive's proof follows"
    );
    // The check ends; nothing reads it here, so it ends in the failure.
    checker.finish(End::Kept);
    bench.send(Message::Catalogue(CatalogueMsg::Checked(End::Kept)));
    assert_ne!(shown(&bench), Shown::Quiet);

    // Off, `browse` off: nothing shows, the proof is gone, no new check.
    bench.send(detected(false, false));
    assert_eq!(shown(&bench), Shown::Quiet);
    assert!(bench.app.consent.aur_browse().is_none());
    assert_eq!(checker.count(), 1);
    // On again: a check starts again.
    bench.send(detected(false, true));
    assert_eq!(checker.count(), 2);
    assert_eq!(shown(&bench), Shown::Loading);
}

/// With `browse` on, turning `enabled` on or off changes nothing of the
/// check: the AUR was shown and stays shown.
#[test]
fn enabled_changing_with_browse_on_starts_no_other_check() {
    let (_scratch, cache) = sandbox("catalogue-browse-on");
    let checker = Arc::new(FakeChecker::holding());
    let mut bench = window(&cache, &checker);
    bench.send(detected(true, false));
    assert_eq!(checker.count(), 1);
    bench.send(detected(true, true));
    bench.send(detected(true, false));
    assert_eq!(checker.count(), 1);
    assert_eq!(shown(&bench), Shown::Loading);
}

/// An administrator who locked `browse` off keeps the AUR hidden even
/// with `enabled` on: no check, no proof for the archive; installing
/// still follows `enabled`.
#[test]
fn a_locked_off_browse_starts_no_check_with_enabled_on() {
    let locks = LockState::Applied {
        source: std::path::PathBuf::from("/etc/hyprnux/store-locks.json"),
        keys: ["sources.aur.browse".to_string()].into(),
    };
    let (_scratch, cache) = sandbox("catalogue-locked");
    let checker = Arc::new(FakeChecker::holding());
    let mut bench = window(&cache, &checker);
    bench.send(detected_under(false, true, locks));
    assert_eq!(checker.count(), 0);
    assert_eq!(shown(&bench), Shown::Quiet);
    assert!(bench.app.consent.aur_browse().is_none());
    assert!(bench.app.consent.aur_enabled().is_some());
    assert!(bench.app.aur_enabled());
    assert!(!bench.app.sources.aur_shown());
}

#[test]
fn a_failed_check_says_so_calmly_and_retry_starts_one_more() {
    let (_scratch, cache) = sandbox("catalogue-retry");
    let checker = Arc::new(FakeChecker::answering(|| End::Offline));
    let mut bench = window(&cache, &checker);
    bench.send(detected(true, false));
    assert_eq!(checker.count(), 1);
    bench.send(Message::Catalogue(CatalogueMsg::Checked(End::Offline)));
    assert_eq!(
        shown(&bench),
        Shown::Failed {
            offline: true,
            cause: "offline"
        }
    );
    bench.send(Message::Catalogue(CatalogueMsg::Retry));
    assert_eq!(checker.count(), 2);
    assert_eq!(shown(&bench), Shown::Loading);
    // Switched off meanwhile: its end shows nothing, and Retry starts none.
    bench.send(detected(false, false));
    bench.send(Message::Catalogue(CatalogueMsg::Checked(End::Failed(
        "status",
    ))));
    assert_eq!(shown(&bench), Shown::Quiet);
    bench.send(Message::Catalogue(CatalogueMsg::Retry));
    assert_eq!(checker.count(), 2);
}

/// The whole way: the AUR turned on starts the check, whose archive (a
/// fixture kept in the sandbox, as the fetch keeps one) the builder reads
/// through its inotify watch, and the page of `foo` shows its three
/// variants.
#[test]
fn the_archive_the_check_keeps_shows_the_variants_on_the_app_page() {
    let (_scratch, cache) = sandbox("catalogue-variants");
    let kept = cache.clone();
    let checker = Arc::new(FakeChecker::answering(move || {
        keep(&kept, &variants(&["foo", "foo-bin", "foo-git"]));
        End::Kept
    }));
    let mut bench = window(&cache, &checker);
    let (_pacman, _handle, snapshots) = builder("catalogue-variants-pacman", &bench);

    // The detection keeps the planner and the catalog the bench holds.
    let planner = bench.app.planner.clone();
    let catalog = std::mem::take(&mut bench.app.catalog);
    bench.send(detected(true, true));
    bench.app.planner = planner;
    bench.app.catalog = catalog;
    assert_eq!(checker.count(), 1);
    bench.send(Message::Catalogue(CatalogueMsg::Checked(End::Kept)));
    assert_eq!(shown(&bench), Shown::Loading, "not read yet");

    let listed = loop {
        let next = snapshots.recv_timeout(GUARD).expect("the archive read");
        if next.community.is_some() {
            break next;
        }
    };
    let id = ItemId::Package(PackageKey::Aur {
        name: "foo".parse().unwrap(),
    });
    let foo = listed.item(&id).expect("foo is listed");
    assert_eq!(foo.entry.offerings().len(), 3, "one item, three variants");
    bench.app.catalog = CatalogState::Ready(listed);
    bench.app.catalogue_built();
    assert_eq!(shown(&bench), Shown::Quiet);

    bench.send(Message::Left(Move::To(Route::App(id), None), None));
    let mut ui = iced_test::Simulator::with_size(
        iced::Settings::default(),
        iced::Size::new(1200.0, 900.0),
        bench.app.view(bench.app.window_id),
    );
    let en = I18n::builtin_for("en");
    for kind in [
        VariantKind::Build,
        VariantKind::Binary,
        VariantKind::Nightly,
    ] {
        let label = en.t(crate::ui::variant_picker::kind_key(kind));
        assert!(ui.find(label.as_str()).is_ok(), "{label}");
    }
}

/// A kept archive the builder refuses never lists the apps: the failure
/// and « Réessayer », whichever comes first, the end of the check or the
/// snapshot; a later snapshot that lists them ends it.
#[test]
fn a_kept_archive_the_catalog_refuses_ends_in_the_failure() {
    // The end first, then the snapshot that refused the archive.
    let (_scratch, checker, mut bench) = checking("catalogue-refused");
    bench.send(Message::Catalogue(CatalogueMsg::Checked(End::Kept)));
    assert_eq!(shown(&bench), Shown::Loading, "not read yet");
    bench.app.catalog = rebuilt(true);
    bench.app.catalogue_built();
    assert_eq!(shown(&bench), UNREAD);
    bench.send(Message::Catalogue(CatalogueMsg::Retry));
    assert_eq!(checker.count(), 2);

    // The snapshot first: the end finds it refused.
    let (_scratch, _checker, mut bench) = checking("catalogue-refused-first");
    bench.app.catalog = rebuilt(true);
    bench.app.catalogue_built();
    bench.send(Message::Catalogue(CatalogueMsg::Checked(End::Kept)));
    assert_eq!(shown(&bench), UNREAD);

    // Another archive read and listed: the failure goes.
    bench.app.catalog = rebuilt(false);
    bench.app.catalogue_built();
    assert_eq!(shown(&bench), Shown::Quiet);
}

/// The whole way again, with an archive kept that the builder cannot open
/// (a link where the check renamed it in) while nothing was shown: the
/// builder still says so, and loading ends with the failure and
/// « Réessayer », never loading until something else changes.
#[test]
fn an_archive_kept_that_the_catalog_cannot_open_ends_in_the_failure() {
    use crate::aur::fixture::keep_link;

    let (scratch, cache) = sandbox("catalogue-unopened");
    let kept = cache.clone();
    let elsewhere = scratch.path().to_path_buf();
    let checker = Arc::new(FakeChecker::answering(move || {
        keep_link(&kept, &elsewhere);
        End::Kept
    }));
    let mut bench = window(&cache, &checker);
    let (_pacman, _handle, snapshots) = builder("catalogue-unopened-pacman", &bench);

    let planner = bench.app.planner.clone();
    let catalog = std::mem::take(&mut bench.app.catalog);
    bench.send(detected(true, true));
    bench.app.planner = planner;
    bench.app.catalog = catalog;
    assert_eq!(checker.count(), 1);
    bench.send(Message::Catalogue(CatalogueMsg::Checked(End::Kept)));
    assert_eq!(shown(&bench), Shown::Loading, "not read yet");

    let refused = loop {
        let next = snapshots
            .recv_timeout(GUARD)
            .expect("a snapshot after the archive kept");
        if next.aur_refused {
            break next;
        }
    };
    assert!(refused.community.is_none());
    bench.app.catalog = CatalogState::Ready(refused);
    bench.app.catalogue_built();
    assert_eq!(shown(&bench), UNREAD);
    bench.send(Message::Catalogue(CatalogueMsg::Retry));
    assert_eq!(checker.count(), 2);
}

/// A kept archive waiting for the catalog while the catalog is lost (no
/// pacman any more): the failure and « Réessayer », never loading forever.
#[test]
fn a_kept_archive_waiting_for_a_lost_catalog_ends_in_the_failure() {
    let (_scratch, checker, mut bench) = checking("catalogue-lost");
    bench.send(Message::Catalogue(CatalogueMsg::Checked(End::Kept)));
    assert_eq!(shown(&bench), Shown::Loading);
    // The next detection finds no pacman: the catalog goes.
    bench.send(detected(true, true));
    assert_eq!(shown(&bench), LOST);
    bench.send(Message::Catalogue(CatalogueMsg::Retry));
    assert_eq!(checker.count(), 2);
}

/// A snapshot that arrives without the AUR's apps after the archive was
/// kept ends loading with the failure and « Réessayer », even when the
/// builder did not say it refused the archive (it could not open it at
/// all): never loading forever. One that lists them then ends the failure.
#[test]
fn a_catalog_without_the_aur_apps_after_the_check_ends_loading() {
    let (_scratch, checker, mut bench) = checking("catalogue-dropped");
    bench.send(Message::Catalogue(CatalogueMsg::Checked(End::Kept)));
    assert_eq!(shown(&bench), Shown::Loading, "not read yet");
    // The snapshot that comes lists nothing of the AUR's, and does not
    // say it refused the archive.
    bench.app.catalog = CatalogState::Ready(Arc::new(crate::ui::test_snapshot("en")));
    bench.app.catalogue_built();
    assert_eq!(shown(&bench), UNREAD);
    bench.send(Message::Catalogue(CatalogueMsg::Retry));
    assert_eq!(checker.count(), 2);
    assert_eq!(shown(&bench), Shown::Loading);

    // Another archive read and listed: the failure goes.
    bench.send(Message::Catalogue(CatalogueMsg::Checked(End::Kept)));
    bench.app.catalog = rebuilt(false);
    bench.app.catalogue_built();
    assert_eq!(shown(&bench), Shown::Quiet);
}

/// A catalog that is never built (no pacman, or a builder that cannot
/// start) leaves loading whichever comes first: the end of the check or
/// the loss of the catalog.
#[test]
fn a_catalog_that_never_builds_does_not_leave_loading_on_screen() {
    for never in [CatalogState::NoPacman, CatalogState::Waiting] {
        // The check ends while the catalog is not there: loading stays
        // until the catalog is lost, then the failure.
        let (_scratch, _checker, mut bench) = checking("catalogue-never-before");
        bench.app.catalog = never;
        bench.send(Message::Catalogue(CatalogueMsg::Checked(End::Kept)));
        bench.app.catalog = CatalogState::NoPacman;
        bench.app.catalogue_lost();
        assert_eq!(shown(&bench), LOST);
    }

    // The check ends after the catalog was lost.
    let (_scratch, _checker, mut bench) = checking("catalogue-never-after");
    bench.app.catalog = CatalogState::NoPacman;
    bench.app.catalogue_lost();
    assert_eq!(shown(&bench), Shown::Loading, "a check runs");
    bench.send(Message::Catalogue(CatalogueMsg::Checked(End::Kept)));
    assert_eq!(shown(&bench), LOST);
}
