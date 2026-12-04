//! The app page's screenshots through `update`: only the page
//! shown, only its catalog addresses, only after consent, two at a time,
//! and nothing kept from a page left. The loads are held by the loader and
//! run here over `FixtureNet`: no thread, no network.

use hyprnux_ui::components::RemoteImageState;
use iced::widget::image::Handle;

use super::action_tests::Bench;
use super::shots_flow::IN_FLIGHT_MAX;
use super::*;
use crate::backend::registry::RegistryError;
use crate::catalog::Shot;
use crate::config::{EffectiveConfig, LockState, Problems, RemoteImages, StoreConfig};
use crate::net::fixture::{FixtureFailure, FixtureNet, Reply};
use crate::net::request::CallKind;
use crate::sources::updates::db_refresh::fixture::FixtureNetwork;
use crate::ui::browsing::Move;
use crate::ui::shots::STRIP_MAX;

const HOST: &str = "img.example.org";

fn address(at: usize) -> String {
    format!("https://{HOST}/app/{at}-624.png")
}

/// A tiny PNG.
fn png() -> Vec<u8> {
    let picture = image::RgbaImage::from_pixel(2, 2, image::Rgba([1, 2, 3, 255]));
    let mut bytes = Vec::new();
    image::DynamicImage::ImageRgba8(picture)
        .write_to(
            &mut std::io::Cursor::new(&mut bytes),
            image::ImageFormat::Png,
        )
        .unwrap();
    bytes
}

/// A window whose settings say `remote`, over the test catalog where the
/// bench's app lists `shots`, its loads answered by `net`.
fn window(remote: RemoteImages, shots: &[String], net: &Arc<FixtureNet>) -> (Bench, ItemId) {
    let (mut bench, _script) = Bench::scripted();
    let id = bench.item();
    let mut snapshot = crate::ui::test_snapshot("en");
    let item = snapshot
        .items
        .iter_mut()
        .find(|item| item.id == id)
        .expect("the bench's app");
    item.screenshots = shots
        .iter()
        .map(|url| Shot {
            url: url.clone(),
            width: Some(624),
            height: Some(351),
            caption: Default::default(),
        })
        .collect();
    bench.app.catalog = CatalogState::Ready(Arc::new(snapshot));
    let mut config = StoreConfig::default();
    config.images.remote = remote;
    let config = Arc::new(EffectiveConfig {
        config,
        locks: LockState::Free,
        problems: Problems::default(),
    });
    // The detection as `SourcesUpdated` keeps it, without its catalog
    // change (it finds no pacman here).
    bench.app.consent.update(&config, None);
    bench.app.sources = SourcesState::Detected(Arc::new(SourcesUpdate {
        config,
        config_followed: true,
        sources: Err(RegistryError::Duplicate(SourceId::Pacman)),
    }));
    bench.app.network = Arc::new(FixtureNetwork::online(Arc::clone(net)));
    (bench, id)
}

/// Every address answered with a picture, but those in `failing`.
fn answering(count: usize, failing: &[usize]) -> Arc<FixtureNet> {
    let mut net = FixtureNet::new().resolve(HOST, &["93.184.215.14"]);
    for at in 0..count {
        net = if failing.contains(&at) {
            net.fail(
                CallKind::ThirdPartyMedia,
                &address(at),
                FixtureFailure::Connect,
            )
        } else {
            net.reply(CallKind::ThirdPartyMedia, &address(at), Reply::ok(&png()))
        };
    }
    Arc::new(net)
}

fn go(bench: &mut Bench, route: Route) {
    bench.send(Message::Left(Move::To(route, None), None));
}

/// The addresses whose loads are held, in order.
fn held(bench: &Bench) -> Vec<String> {
    bench
        .app
        .shots
        .held
        .iter()
        .map(|(_, key, _)| key.clone())
        .collect()
}

fn loading(bench: &Bench) -> usize {
    (0..16)
        .filter(|at| bench.app.shot_images.get(&address(*at)) == Some(&RemoteImageState::Loading))
        .count()
}

/// Runs the held loads (over the fixture) and hands their answers to the
/// window, one at a time, until none is left.
fn run_all(bench: &mut Bench) {
    while !bench.app.shots.held.is_empty() {
        let (number, key, job) = bench.app.shots.held.remove(0);
        let handle = job
            .run()
            .map(|picture| Handle::from_rgba(picture.width, picture.height, picture.rgba));
        bench.send(Message::Shots(ShotsMsg::Loaded(number, key, handle)));
        assert!(loading(bench) <= IN_FLIGHT_MAX, "two at a time at most");
    }
}

#[test]
fn without_consent_nothing_is_asked_and_the_page_offers_it() {
    let shots: Vec<String> = (0..3).map(address).collect();
    let net = answering(3, &[]);
    let (mut bench, id) = window(RemoteImages::Ask, &shots, &net);
    go(&mut bench, Route::App(id.clone()));
    assert!(held(&bench).is_empty());
    assert_eq!(bench.app.shot_images.shown(), 0);
    assert!(bench.app.shot_images.asks(), "« Afficher les images »");
    // Another page: nothing offered there.
    go(&mut bench, Route::Discover);
    assert!(!bench.app.shot_images.asks());
    go(&mut bench, Route::App(id));
    // The press: the image consent, and the first loads.
    bench.send(Message::Shots(ShotsMsg::Allow));
    assert!(!bench.app.shot_images.asks());
    assert_eq!(held(&bench), shots[..IN_FLIGHT_MAX]);
    assert_eq!(net.calls(), 0, "held, not run yet");

    // Settings' off wins over the press, and offers nothing.
    let (mut bench, id) = window(RemoteImages::Off, &shots, &net);
    go(&mut bench, Route::App(id));
    assert!(!bench.app.shot_images.asks());
    bench.send(Message::Shots(ShotsMsg::Allow));
    assert!(held(&bench).is_empty());
    assert_eq!(net.calls(), 0);
}

#[test]
fn only_the_page_shown_asks_and_only_for_its_own_addresses() {
    let shots: Vec<String> = (0..3).map(address).collect();
    let net = answering(3, &[]);
    // An address that is not public https on 443 is never asked for.
    let mut listed = vec![
        "http://img.example.org/plain.png".to_string(),
        "https://img.example.org:8443/port.png".to_string(),
    ];
    listed.extend(shots.iter().cloned());
    let (mut bench, id) = window(RemoteImages::On, &listed, &net);
    // Not on the app's page: nothing.
    bench.send(Message::Inert);
    assert!(held(&bench).is_empty());
    go(&mut bench, Route::App(id));
    assert_eq!(held(&bench), shots[..IN_FLIGHT_MAX]);
    run_all(&mut bench);
    let asked: Vec<String> = net.seen().into_iter().map(|hop| hop.url).collect();
    assert_eq!(asked, shots);
    assert_eq!(bench.app.shot_images.shown(), 3);
    assert!(net
        .seen()
        .iter()
        .all(|hop| hop.kind == CallKind::ThirdPartyMedia));
}

#[test]
fn two_at_a_time_up_to_the_strip_and_a_failure_leaves_its_place() {
    let shots: Vec<String> = (0..8).map(address).collect();
    let net = answering(8, &[2]);
    let (mut bench, id) = window(RemoteImages::On, &shots, &net);
    go(&mut bench, Route::App(id));
    assert_eq!(held(&bench), shots[..2]);
    run_all(&mut bench);
    // The third failed: the seventh took its place; the eighth was never
    // needed.
    let asked: Vec<String> = net.seen().into_iter().map(|hop| hop.url).collect();
    assert_eq!(asked, shots[..7]);
    assert_eq!(bench.app.shot_images.shown(), STRIP_MAX);
    assert_eq!(
        bench.app.shot_images.get(&shots[2]),
        Some(&RemoteImageState::Failed)
    );
    assert_eq!(bench.app.shot_images.get(&shots[7]), None);
    assert!(matches!(
        bench.app.shot_images.get(&shots[6]),
        Some(RemoteImageState::Loaded(_))
    ));
}

#[test]
fn an_address_listed_twice_is_loaded_once_and_holds_no_place() {
    let shots = vec![address(0), address(0), address(1), address(1), address(2)];
    let net = answering(3, &[]);
    let (mut bench, id) = window(RemoteImages::On, &shots, &net);
    go(&mut bench, Route::App(id));
    assert_eq!(held(&bench), [address(0), address(1)]);
    run_all(&mut bench);
    let asked: Vec<String> = net.seen().into_iter().map(|hop| hop.url).collect();
    assert_eq!(asked, [address(0), address(1), address(2)]);
    assert_eq!(bench.app.shot_images.shown(), 3);
    assert_eq!(loading(&bench), 0, "no load left waiting");
}

#[test]
fn a_page_left_cancels_its_loads_and_drops_their_late_answers() {
    let shots: Vec<String> = (0..4).map(address).collect();
    let net = answering(4, &[]);
    let (mut bench, id) = window(RemoteImages::On, &shots, &net);
    go(&mut bench, Route::App(id.clone()));
    let first: Vec<_> = std::mem::take(&mut bench.app.shots.held);
    assert_eq!(first.len(), IN_FLIGHT_MAX);
    go(&mut bench, Route::Discover);
    assert!(first.iter().all(|(_, _, job)| job.cancel.is_cancelled()));
    assert_eq!(bench.app.shot_images.shown(), 0, "the pictures go");
    // A late answer for the page left shows nowhere.
    let handle = Handle::from_rgba(1, 1, vec![255; 4]);
    let (number, key, _) = &first[0];
    bench.send(Message::Shots(ShotsMsg::Loaded(
        *number,
        key.clone(),
        Some(handle.clone()),
    )));
    assert_eq!(bench.app.shot_images.get(key), None);
    // Back on the page: its loads start again, and the old answer still
    // counts for nothing.
    go(&mut bench, Route::App(id));
    assert_eq!(held(&bench), shots[..IN_FLIGHT_MAX]);
    bench.send(Message::Shots(ShotsMsg::Loaded(
        *number,
        key.clone(),
        Some(handle),
    )));
    assert_eq!(
        bench.app.shot_images.get(key),
        Some(&RemoteImageState::Loading)
    );
    assert_eq!(loading(&bench), IN_FLIGHT_MAX);
    // A cancelled load asks nothing.
    assert_eq!(first[1].2.run(), None);
    assert_eq!(net.calls(), 0);
}
