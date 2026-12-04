//! The window at the level Settings' switch sends (`settings_level`): the
//! AUR's apps, shown with `sources.aur.browse` on, appear in a search only
//! once the level is Advanced, and go when it is Basic again.

use super::action_tests::Bench;
use super::*;

/// Whether the whole window, as `bench` draws it, shows `text`.
fn window_shows(bench: &Bench, text: &str) -> bool {
    let mut ui = iced_test::Simulator::with_size(
        iced::Settings::default(),
        iced::Size::new(1200.0, 800.0),
        bench.app.view(bench.app.window_id),
    );
    ui.find(text).is_ok()
}

#[test]
fn the_aur_section_follows_the_level_settings_sends() {
    let (mut bench, _script) = Bench::scripted();
    // `sources.aur.browse` on: the catalog holds the AUR's apps.
    let snapshot = crate::ui::test_snapshot("en")
        .with_community(Some(Arc::new(crate::aur::fixture::community())));
    bench.app.catalog = CatalogState::Ready(Arc::new(snapshot));
    bench.app.browsing.make_move(
        Move::Search("aurpaint".into()),
        0.0,
        bench.app.catalog.view(),
    );
    // A group header draws its label in capitals.
    let heading = I18n::builtin_for("en")
        .t(keys::SEARCH_ADVANCED_COMMUNITY)
        .to_uppercase();
    assert!(!window_shows(&bench, &heading), "Basic");

    bench.send(Message::LevelChanged(Level::Advanced));
    assert_eq!(bench.app.level, Level::Advanced);
    assert!(window_shows(&bench, &heading), "Advanced");
    assert!(window_shows(&bench, "aurpaint"));

    // The same level again changes nothing; Basic takes the section away.
    bench.send(Message::LevelChanged(Level::Advanced));
    assert!(window_shows(&bench, &heading));
    bench.send(Message::LevelChanged(Level::Basic));
    assert!(!window_shows(&bench, &heading), "Basic again");
}
