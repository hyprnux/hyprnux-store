//! The window at the level Settings' switch sends (`settings_level`) and
//! with the AUR settings in force: the AUR's apps, shown by
//! `sources.aur.enabled` or `sources.aur.browse`, appear in a search in
//! Advanced either way, and in Basic only with `enabled` on. They go when
//! the level or the setting takes them away, with no other trigger.

use super::action_tests::Bench;
use super::*;
use crate::backend::registry::RegistryError;
use crate::config::{EffectiveConfig, LockState, Problems, StoreConfig};
use crate::planner::test_runner::Script;

/// Whether the whole window, as `bench` draws it, shows `text`.
fn window_shows(bench: &Bench, text: &str) -> bool {
    let mut ui = iced_test::Simulator::with_size(
        iced::Settings::default(),
        iced::Size::new(1200.0, 800.0),
        bench.app.view(bench.app.window_id),
    );
    ui.find(text).is_ok()
}

/// A detection's settings with `enabled` and `browse` as given, no lock.
fn sources(enabled: bool, browse: bool) -> SourcesState {
    let mut config = StoreConfig::default();
    config.sources.aur.enabled = enabled;
    config.sources.aur.browse = browse;
    SourcesState::Detected(Arc::new(SourcesUpdate {
        config: Arc::new(EffectiveConfig {
            config,
            locks: LockState::Free,
            problems: Problems::default(),
        }),
        config_followed: true,
        sources: Err(RegistryError::Duplicate(SourceId::Pacman)),
    }))
}

/// What the builder would hand the window for these settings: the
/// catalog holds the AUR's apps exactly when the AUR is shown.
fn snapshot_for(sources: &SourcesState) -> CatalogState {
    let snapshot = crate::ui::test_snapshot("en");
    let snapshot = if sources.aur_shown() {
        snapshot.with_community(Some(Arc::new(crate::aur::fixture::community())))
    } else {
        snapshot
    };
    CatalogState::Ready(Arc::new(snapshot))
}

/// The window with these settings applied as a detection applies them,
/// searching `aurpaint`.
fn bench_for(enabled: bool, browse: bool) -> (Bench, Script) {
    let (mut bench, script) = Bench::scripted();
    bench.app.sources = sources(enabled, browse);
    bench.app.follow_aur_in_basic();
    bench.app.catalog = snapshot_for(&bench.app.sources);
    bench.app.browsing.make_move(
        Move::Search("aurpaint".into()),
        0.0,
        bench.app.catalog.view(),
    );
    (bench, script)
}

/// The header of the AUR's section: a group header draws its label in
/// capitals.
fn heading() -> String {
    I18n::builtin_for("en")
        .t(keys::SEARCH_COMMUNITY)
        .to_uppercase()
}

/// Whether the window lists the AUR's app. Its name is not a sign: the
/// search field holds it (the text selector reads a field's value too). The
/// badge only a result's card draws, and the section's header, are: they
/// must come and go together.
fn lists_the_aur(bench: &Bench) -> bool {
    let badge = I18n::builtin_for("en").t(keys::CARD_COMMUNITY);
    let listed = window_shows(bench, &badge);
    assert_eq!(window_shows(bench, &heading()), listed, "its header");
    listed
}

/// Every combination of the two settings, at each level.
#[test]
fn the_aur_section_follows_the_settings_and_the_level() {
    for (enabled, browse, basic, advanced) in [
        (false, false, false, false),
        // Turning the AUR on shows it, at both levels.
        (true, false, true, true),
        // Only seen: Advanced, as before.
        (false, true, false, true),
        (true, true, true, true),
    ] {
        let (mut bench, _script) = bench_for(enabled, browse);
        assert_eq!(bench.app.level, Level::Basic);
        assert_eq!(
            lists_the_aur(&bench),
            basic,
            "Basic, enabled {enabled}, browse {browse}"
        );
        bench.send(Message::LevelChanged(Level::Advanced));
        assert_eq!(bench.app.level, Level::Advanced);
        assert_eq!(
            lists_the_aur(&bench),
            advanced,
            "Advanced, enabled {enabled}, browse {browse}"
        );
        // The same level again changes nothing; Basic again is Basic's.
        bench.send(Message::LevelChanged(Level::Advanced));
        assert_eq!(lists_the_aur(&bench), advanced);
        bench.send(Message::LevelChanged(Level::Basic));
        assert_eq!(
            lists_the_aur(&bench),
            basic,
            "Basic again, enabled {enabled}, browse {browse}"
        );
    }
}

/// Turning `enabled` on while the window runs shows the AUR in a Basic
/// search the moment the catalog holds its apps, and turning it off takes
/// them away: no restart, no other trigger.
#[test]
fn turning_the_aur_on_and_off_reaches_a_basic_search_while_the_window_runs() {
    let (mut bench, _script) = bench_for(false, false);
    assert!(!lists_the_aur(&bench));

    // On: the detection's settings, then the snapshot the builder sends.
    bench.app.sources = sources(true, false);
    bench.app.follow_aur_in_basic();
    bench.app.catalog = snapshot_for(&bench.app.sources);
    bench.app.browsing.refresh_found(bench.app.catalog.view());
    assert!(lists_the_aur(&bench), "on");

    // Off, `browse` off: the AUR goes.
    bench.app.sources = sources(false, false);
    bench.app.follow_aur_in_basic();
    bench.app.catalog = snapshot_for(&bench.app.sources);
    bench.app.browsing.refresh_found(bench.app.catalog.view());
    assert!(!lists_the_aur(&bench), "off again");

    // Off with `browse` on: still seen in Advanced, and no longer in Basic.
    bench.app.sources = sources(false, true);
    bench.app.follow_aur_in_basic();
    bench.app.catalog = snapshot_for(&bench.app.sources);
    bench.app.browsing.refresh_found(bench.app.catalog.view());
    assert!(!lists_the_aur(&bench), "browse alone, Basic");
    bench.send(Message::LevelChanged(Level::Advanced));
    assert!(lists_the_aur(&bench), "browse alone, Advanced");
}

/// The change of `enabled` alone, with the AUR's apps already in the
/// catalog (`browse` on the whole time), searches again by itself.
#[test]
fn enabled_alone_changing_searches_again_with_the_catalog_unchanged() {
    let (mut bench, _script) = bench_for(false, true);
    assert!(!lists_the_aur(&bench), "Basic, browse alone");
    bench.app.sources = sources(true, true);
    bench.app.follow_aur_in_basic();
    assert!(lists_the_aur(&bench), "enabled turned on");
    bench.app.sources = sources(false, true);
    bench.app.follow_aur_in_basic();
    assert!(!lists_the_aur(&bench), "enabled turned off");
}

/// Where the AUR's catalogue loads or failed, Basic says so only while the
/// AUR is on; Advanced says so for either setting.
#[test]
fn the_state_of_the_catalogue_follows_the_same_levels() {
    use crate::aur::check::Shown;
    for (enabled, browse, basic, advanced) in [
        (false, true, false, true),
        (true, false, true, true),
        (true, true, true, true),
    ] {
        let (mut bench, _script) = bench_for(enabled, browse);
        bench.app.catalogue.set_shown(Shown::Loading);
        assert_eq!(
            bench.app.community_state_shown(),
            if basic { Shown::Loading } else { Shown::Quiet },
            "Basic, enabled {enabled}, browse {browse}"
        );
        bench.send(Message::LevelChanged(Level::Advanced));
        assert_eq!(
            bench.app.community_state_shown(),
            if advanced {
                Shown::Loading
            } else {
                Shown::Quiet
            },
            "Advanced, enabled {enabled}, browse {browse}"
        );
    }
}
