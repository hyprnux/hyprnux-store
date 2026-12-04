//! One screenshot's load over `FixtureNet` and a sandbox cache: consent,
//! the cache, the caps and the decode. Nothing here touches the network.

use std::io::Cursor;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use super::cache::{self, FILE_MAX, FOLDER};
use super::*;
use crate::config::{EffectiveConfig, LockState, Problems, RemoteImages, StoreConfig};
use crate::net::consent::ConsentCells;
use crate::net::error::FetchError;
use crate::net::fixture::{FixtureFailure, FixtureNet, Reply};
use crate::net::request::CallKind;
use crate::net::Net;
use crate::sources::updates::db_refresh::fixture::FixtureNetwork;
use crate::test_support::Scratch;

const SHOT: &str = "https://img.example.org/app/shot-624.png";
/// A public address picked by hand.
const PUBLIC: &str = "93.184.215.14";

fn cells(remote: RemoteImages) -> ConsentCells {
    let mut config = StoreConfig::default();
    config.images.remote = remote;
    let cells = ConsentCells::new();
    cells.update(
        &EffectiveConfig {
            config,
            locks: LockState::Free,
            problems: Problems::default(),
        },
        None,
    );
    cells
}

/// A `width` × `height` picture in `format`.
fn encoded(width: u32, height: u32, format: image::ImageFormat) -> Vec<u8> {
    let picture = image::RgbImage::from_pixel(width, height, image::Rgb([200, 40, 90]));
    let mut bytes = Vec::new();
    image::DynamicImage::ImageRgb8(picture)
        .write_to(&mut Cursor::new(&mut bytes), format)
        .unwrap();
    bytes
}

fn png(width: u32, height: u32) -> Vec<u8> {
    encoded(width, height, image::ImageFormat::Png)
}

/// The fixture network answering `reply` for [`SHOT`].
fn answering(reply: Reply) -> Arc<FixtureNet> {
    Arc::new(
        FixtureNet::new()
            .resolve("img.example.org", &[PUBLIC])
            .reply(CallKind::ThirdPartyMedia, SHOT, reply),
    )
}

struct Setup {
    scratch: Scratch,
    cells: ConsentCells,
    network: Arc<FixtureNetwork>,
    net: Arc<FixtureNet>,
}

impl Setup {
    fn new(label: &str, net: Arc<FixtureNet>) -> Self {
        Self {
            scratch: Scratch::new(label),
            cells: cells(RemoteImages::On),
            network: Arc::new(FixtureNetwork::online(Arc::clone(&net))),
            net,
        }
    }

    fn cache(&self) -> CacheDir {
        CacheDir::Sandbox(self.scratch.path().join("cache"))
    }

    fn job(&self) -> Job {
        Job {
            url: ThirdPartyMediaUrl::parse(SHOT).unwrap(),
            consent: self.cells.image_consent().expect("images on"),
            network: Arc::clone(&self.network) as Arc<dyn Network + Send + Sync>,
            cache: self.cache(),
            cancel: CancelToken::new(),
        }
    }

    fn folder(&self) -> std::path::PathBuf {
        self.scratch.path().join("cache/hyprnux-store").join(FOLDER)
    }

    fn kept(&self) -> Vec<String> {
        let Ok(listing) = std::fs::read_dir(self.folder()) else {
            return Vec::new();
        };
        let mut names: Vec<String> = listing
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }
}

fn key() -> String {
    cache::key(ThirdPartyMediaUrl::parse(SHOT).unwrap().url())
}

// --- Decode -------------------------------------------------------------

#[test]
fn png_jpeg_and_webp_decode_to_rgba() {
    for format in [
        image::ImageFormat::Png,
        image::ImageFormat::Jpeg,
        image::ImageFormat::WebP,
    ] {
        let picture = decode(&encoded(3, 2, format)).unwrap_or_else(|| panic!("{format:?}"));
        assert_eq!((picture.width, picture.height), (3, 2), "{format:?}");
        assert_eq!(picture.rgba.len(), 3 * 2 * 4, "{format:?}");
    }
}

#[test]
fn another_format_or_a_corrupt_body_is_dropped() {
    // A GIF's signature, whatever follows: not one of the three.
    assert!(decode(b"GIF89a\x01\x00\x01\x00\x00\x00\x00;").is_none());
    assert!(decode(b"<svg xmlns='http://www.w3.org/2000/svg'/>").is_none());
    assert!(decode(b"not a picture at all").is_none());
    assert!(decode(&[]).is_none());
    // A PNG cut short: its signature, no picture.
    let whole = png(16, 16);
    assert!(decode(&whole[..whole.len() / 2]).is_none());
}

#[test]
fn a_picture_over_the_side_limit_is_refused() {
    assert!(decode(&png(SIDE_MAX + 1, 1)).is_none());
    assert!(decode(&png(1, SIDE_MAX + 1)).is_none());
    assert!(decode(&png(SIDE_MAX, 1)).is_some());
}

#[test]
fn a_large_picture_is_kept_scaled_down_with_its_ratio() {
    let picture = decode(&png(KEPT_SIDE_MAX * 2, 20)).unwrap();
    assert_eq!(picture.width, KEPT_SIDE_MAX);
    assert_eq!(picture.height, 10);
    assert_eq!(
        picture.rgba.len(),
        KEPT_SIDE_MAX as usize * 10 * 4,
        "the bitmap is the scaled one"
    );
}

// --- Consent, network and cache -----------------------------------------

#[test]
fn without_consent_nothing_is_read_or_asked() {
    let setup = Setup::new("media-no-consent", answering(Reply::ok(&png(4, 4))));
    let job = setup.job();
    // A picture kept from before the switch went off.
    let folder = setup.cache().open().unwrap().unwrap();
    cache::write(&folder, &key(), &png(4, 4)).unwrap();
    setup.cells.update(
        &EffectiveConfig {
            config: StoreConfig::default(),
            locks: LockState::Free,
            problems: Problems::default(),
        },
        None,
    );
    assert!(setup.cells.image_consent().is_none(), "ask, never answered");
    assert_eq!(job.run(), None);
    assert_eq!(setup.net.calls(), 0);
    assert_eq!(setup.network.reads(), 0, "not even NetworkManager");
}

#[test]
fn a_fetched_picture_is_kept_by_its_hash_and_read_back_without_a_request() {
    let setup = Setup::new("media-fetch", answering(Reply::ok(&png(4, 3))));
    let picture = setup.job().run().expect("decoded");
    assert_eq!((picture.width, picture.height), (4, 3));
    let seen = setup.net.seen();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].kind, CallKind::ThirdPartyMedia);
    assert_eq!(seen[0].url, SHOT);
    // Kept under the hash of its address: no part of it names the file.
    let kept = setup.kept();
    assert_eq!(kept, [key()]);
    assert!(!kept[0].contains("shot") && !kept[0].contains("img"));
    let mode = std::os::unix::fs::PermissionsExt::mode(
        &std::fs::metadata(setup.folder().join(&kept[0]))
            .unwrap()
            .permissions(),
    );
    assert_eq!(mode & 0o777, 0o600);
    // Again: the cache answers, nothing is asked.
    let again = setup.job().run().expect("from the cache");
    assert_eq!(again, picture);
    assert_eq!(setup.net.calls(), 1);
    assert_eq!(setup.network.reads(), 1);
}

#[test]
fn a_body_over_the_cap_is_refused_while_reading_and_never_kept() {
    // The body passes the cap, then the connection fails: a loop that read
    // to the end would give the I/O error, not the cap.
    let over = vec![0x89; usize::try_from(FILE_MAX).unwrap() + 1];
    let reply = || Reply::status(200).body(&over).then(FixtureFailure::Io);
    let net = answering(reply());
    let consent = cells(RemoteImages::On).image_consent().unwrap();
    let request = Request::media(ThirdPartyMediaUrl::parse(SHOT).unwrap(), &consent);
    assert_eq!(
        Net::Fixture(Arc::clone(&net)).fetch(&request, &CancelToken::new()),
        Err(FetchError::TooLarge { cap: FILE_MAX })
    );
    let setup = Setup::new("media-over", answering(reply()));
    assert_eq!(setup.job().run(), None);
    assert!(setup.kept().is_empty());
}

#[test]
fn a_corrupt_or_oversized_picture_is_dropped_and_never_kept() {
    for (label, body) in [
        ("media-corrupt", b"\x89PNG\r\n\x1a\nbroken".to_vec()),
        ("media-wide", png(SIDE_MAX + 1, 1)),
    ] {
        let setup = Setup::new(label, answering(Reply::ok(&body)));
        assert_eq!(setup.job().run(), None, "{label}");
        assert_eq!(setup.net.calls(), 1, "{label}");
        assert!(setup.kept().is_empty(), "{label}");
    }
}

#[test]
fn a_kept_file_that_does_not_decode_is_dropped_and_fetched_again() {
    let setup = Setup::new("media-bad-kept", answering(Reply::ok(&png(2, 2))));
    let folder = setup.cache().open().unwrap().unwrap();
    cache::write(&folder, &key(), b"garbage").unwrap();
    assert!(setup.job().run().is_some());
    assert_eq!(setup.net.calls(), 1);
    assert_eq!(
        cache::read(&folder, &key()).as_deref(),
        Some(png(2, 2).as_slice())
    );
}

#[test]
fn a_kept_link_or_a_file_open_to_others_is_a_miss() {
    use std::os::unix::fs::{symlink, PermissionsExt};
    let setup = Setup::new("media-refused", answering(Reply::ok(&png(2, 2))));
    let folder = setup.cache().open().unwrap().unwrap();
    cache::write(&folder, &key(), &png(2, 2)).unwrap();
    let file = setup.folder().join(key());
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(cache::read(&folder, &key()), None);
    std::fs::remove_file(&file).unwrap();
    let elsewhere = setup.scratch.path().join("elsewhere.png");
    std::fs::write(&elsewhere, png(2, 2)).unwrap();
    symlink(&elsewhere, &file).unwrap();
    assert_eq!(cache::read(&folder, &key()), None);
}

#[test]
fn a_failed_request_gives_nothing() {
    let net = Arc::new(
        FixtureNet::new()
            .resolve("img.example.org", &[PUBLIC])
            .fail(CallKind::ThirdPartyMedia, SHOT, FixtureFailure::Connect),
    );
    let setup = Setup::new("media-failed", net);
    assert_eq!(setup.job().run(), None);
    // A cancelled job asks nothing.
    let job = setup.job();
    job.cancel.cancel();
    assert_eq!(job.run(), None);
    assert_eq!(setup.net.calls(), 1);
}

#[test]
fn the_cache_drops_its_oldest_files_past_its_bound() {
    let setup = Setup::new("media-evict", Arc::new(FixtureNet::new()));
    let folder = setup.cache().open().unwrap().unwrap();
    let names: Vec<String> = (0u8..4).map(|at| crate::hex::hex(&[at; 32])).collect();
    let base = SystemTime::now() - Duration::from_secs(3600);
    for (at, name) in names.iter().enumerate() {
        cache::write(&folder, name, &[at as u8; 100]).unwrap();
        // The first written is the oldest.
        std::fs::File::options()
            .write(true)
            .open(setup.folder().join(name))
            .unwrap()
            .set_modified(base + Duration::from_secs(at as u64 * 60))
            .unwrap();
    }
    // A name no key has is never counted nor removed.
    std::fs::write(setup.folder().join("notes"), [0u8; 1000]).unwrap();
    let held = crate::private_dir::open_private_dir(
        folder.fd(),
        FOLDER,
        rustix::process::geteuid().as_raw(),
    )
    .unwrap();
    cache::evict(&held, 250);
    let mut left = names[2..].to_vec();
    left.push("notes".into());
    left.sort();
    assert_eq!(setup.kept(), left);
    // Within the bound: nothing goes.
    cache::evict(&held, 250);
    assert_eq!(setup.kept(), left);
    assert_eq!(cache::TOTAL_MAX, 64 * 1024 * 1024);
}
