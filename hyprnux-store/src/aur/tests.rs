//! The archive kept in the cache and, with the `net` feature, its fetch:
//! through a fixture network and a sandbox cache, never the real ones.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use super::fixture::{archive, entry};
use super::*;
use crate::test_support::Scratch;

/// The archive file of a sandbox cache.
fn archive_file(cache: &CacheDir) -> PathBuf {
    cache::archive_path(cache).unwrap()
}

/// Writes `bytes` as the kept archive, as a fetch would.
fn keep(cache: &CacheDir, bytes: &[u8], state: &cache::FetchState) {
    let folder = cache.open().unwrap().unwrap();
    cache::write(&folder, bytes, state).unwrap();
}

fn state(etag: Option<&str>, fetched_at: u64) -> cache::FetchState {
    cache::FetchState {
        etag: etag.map(str::to_string),
        fetched_at,
    }
}

#[test]
fn the_source_reads_the_kept_archive_and_then_only_its_stamp() {
    let scratch = Scratch::new("aur-source");
    let cache = CacheDir::Sandbox(scratch.path().join("cache"));
    let source = AurSource::of(cache.clone());
    assert!(matches!(source.read(None), Change::Gone));
    keep(&cache, &archive(&[entry("aurpaint", "x")]), &state(None, 1));
    let Change::Read(stamp, Ok(read)) = source.read(None) else {
        panic!("the archive is read");
    };
    assert_eq!(read.packages.len(), 1);
    assert!(matches!(source.read(Some(stamp)), Change::Same));
    // A new file is read again.
    keep(
        &cache,
        &archive(&[entry("a", "x"), entry("b", "x")]),
        &state(None, 2),
    );
    let Change::Read(_, Ok(read)) = source.read(Some(stamp)) else {
        panic!("a new archive is read");
    };
    assert_eq!(read.packages.len(), 2);
    assert_eq!(
        fs::metadata(archive_file(&cache))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
}

/// A kept archive others can write, or a link, is not read, and is told
/// apart from none: something is kept that no reader takes.
#[test]
fn a_kept_archive_others_can_write_or_a_link_is_not_read() {
    let scratch = Scratch::new("aur-source-trust");
    let cache = CacheDir::Sandbox(scratch.path().join("cache"));
    let source = AurSource::of(cache.clone());
    keep(&cache, &archive(&[entry("aurpaint", "x")]), &state(None, 1));
    let file = archive_file(&cache);
    fs::set_permissions(&file, fs::Permissions::from_mode(0o622)).unwrap();
    assert!(matches!(source.read(None), Change::Unreadable));
    fs::remove_file(&file).unwrap();
    // The folder without its archive: none.
    assert!(matches!(source.read(None), Change::Gone));
    let elsewhere = scratch.path().join("elsewhere.gz");
    fs::write(&elsewhere, archive(&[entry("aurpaint", "x")])).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &file).unwrap();
    assert!(matches!(source.read(None), Change::Unreadable));
    // `aur/` itself a link: kept, and not read either.
    let folder = file.parent().unwrap().to_path_buf();
    let moved = scratch.path().join("aur-elsewhere");
    fs::rename(&folder, &moved).unwrap();
    std::os::unix::fs::symlink(&moved, &folder).unwrap();
    assert!(matches!(source.read(None), Change::Unreadable));
}

#[test]
fn a_refused_archive_is_read_as_refused_whole() {
    let scratch = Scratch::new("aur-source-refused");
    let cache = CacheDir::Sandbox(scratch.path().join("cache"));
    keep(&cache, b"not gzip", &state(None, 1));
    assert!(matches!(
        AurSource::of(cache).read(None),
        Change::Read(_, Err(archive::ArchiveError::Gzip))
    ));
    assert!(matches!(AurSource::none().read(None), Change::Gone));
}

#[cfg(feature = "net")]
mod fetching {
    use std::sync::Arc;

    use super::*;
    use crate::aur::fetch::{fetch, Cause, Outcome, REFRESH_AFTER};
    use crate::config::{EffectiveConfig, LockState, Problems, StoreConfig};
    use crate::net::consent::{AurBrowse, ConsentCells};
    use crate::net::fixture::{FixtureNet, Reply};
    use crate::net::request::CallKind;
    use crate::net::Net;

    const URL: &str = "https://aur.archlinux.org/packages-meta-ext-v1.json.gz";
    const HOST: &str = "aur.archlinux.org";
    const PUBLIC: &str = "93.184.215.14";
    /// A day in 2026, seconds since the epoch.
    const NOW: u64 = 1_790_000_000;

    fn cells(browse: bool, builder: bool) -> ConsentCells {
        let mut config = StoreConfig::default();
        config.sources.aur.browse = browse;
        config.sources.aur.enabled = builder;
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

    fn browse() -> (ConsentCells, AurBrowse) {
        let cells = cells(true, false);
        let proof = cells.aur_browse().unwrap();
        (cells, proof)
    }

    fn net(reply: Reply) -> (Arc<FixtureNet>, Net) {
        let fixture = Arc::new(FixtureNet::new().resolve(HOST, &[PUBLIC]).reply(
            CallKind::AurMeta,
            URL,
            reply,
        ));
        (Arc::clone(&fixture), Net::Fixture(fixture))
    }

    fn sandbox(label: &str) -> (Scratch, CacheDir) {
        let scratch = Scratch::new(label);
        let cache = CacheDir::Sandbox(scratch.path().join("cache"));
        (scratch, cache)
    }

    fn kept(cache: &CacheDir) -> Option<Vec<u8>> {
        fs::read(archive_file(cache)).ok()
    }

    fn kept_state(cache: &CacheDir) -> Option<cache::FetchState> {
        cache::read_state(&cache.open().unwrap().unwrap())
    }

    #[test]
    fn off_fetches_nothing_and_writes_nothing() {
        let (_scratch, cache) = sandbox("aur-fetch-off");
        let body = archive(&[entry("aurpaint", "x")]);
        let (fixture, net) = net(Reply::ok(&body));
        // Neither setting on: no proof.
        let cells = cells(false, false);
        assert_eq!(
            fetch(&cache, cells.aur_browse().as_ref(), Some(&net), NOW),
            Outcome::Off
        );
        assert_eq!(fixture.calls(), 0);
        assert!(
            !cache.path().unwrap().exists(),
            "not even the cache folder is made"
        );
    }

    /// The AUR turned on is shown, so its archive is fetched with `browse`
    /// off; an administrator's locked-off `browse` keeps it unread.
    #[test]
    fn turning_the_aur_on_fetches_its_archive_unless_browse_is_locked_off() {
        let (_scratch, cache) = sandbox("aur-fetch-enabled");
        let body = archive(&[entry("aurpaint", "x")]);
        let (fixture, seam) = net(Reply::ok(&body));
        let on = cells(false, true);
        assert_eq!(
            fetch(&cache, on.aur_browse().as_ref(), Some(&seam), NOW),
            Outcome::Replaced
        );
        assert_eq!(fixture.calls(), 1);

        let (_scratch, cache) = sandbox("aur-fetch-locked");
        let (fixture, seam) = net(Reply::ok(&body));
        let mut config = StoreConfig::default();
        config.sources.aur.enabled = true;
        let locked = ConsentCells::new();
        locked.update(
            &EffectiveConfig {
                config,
                locks: LockState::Applied {
                    source: std::path::PathBuf::from("/etc/hyprnux/store-locks.json"),
                    keys: ["sources.aur.browse".to_string()].into(),
                },
                problems: Problems::default(),
            },
            None,
        );
        assert_eq!(
            fetch(&cache, locked.aur_browse().as_ref(), Some(&seam), NOW),
            Outcome::Off
        );
        assert_eq!(fixture.calls(), 0);
    }

    #[test]
    fn a_fetch_keeps_the_archive_its_state_and_sends_one_plain_get() {
        let (_scratch, cache) = sandbox("aur-fetch-fresh");
        let (_cells, proof) = browse();
        let body = archive(&[entry("aurpaint", "x")]);
        let (fixture, net) = net(Reply::ok(&body).header("ETag", "\"v1\""));
        assert_eq!(
            fetch(&cache, Some(&proof), Some(&net), NOW),
            Outcome::Replaced
        );
        assert_eq!(kept(&cache).as_deref(), Some(&body[..]));
        assert_eq!(kept_state(&cache), Some(state(Some("\"v1\""), NOW)));
        let seen = fixture.seen();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].url, URL);
        for (name, _) in &seen[0].headers {
            let name = name.to_ascii_lowercase();
            assert!(
                !["cookie", "authorization", "proxy-authorization"].contains(&name.as_str()),
                "{name}"
            );
        }
        // Within the day: nothing asked.
        assert_eq!(
            fetch(&cache, Some(&proof), Some(&net), NOW + REFRESH_AFTER - 1),
            Outcome::Recent
        );
        assert_eq!(fixture.calls(), 1);
    }

    #[test]
    fn a_day_later_the_get_names_the_kept_version_and_a_304_keeps_it() {
        let (_scratch, cache) = sandbox("aur-fetch-304");
        let (_cells, proof) = browse();
        let body = archive(&[entry("aurpaint", "x")]);
        keep(&cache, &body, &state(Some("\"v1\""), NOW));
        let later = NOW + REFRESH_AFTER;
        let fixture = Arc::new(FixtureNet::new().resolve(HOST, &[PUBLIC]).reply_when(
            CallKind::AurMeta,
            URL,
            Some("\"v1\""),
            None,
            Reply::status(304),
        ));
        let net = Net::Fixture(Arc::clone(&fixture));
        assert_eq!(
            fetch(&cache, Some(&proof), Some(&net), later),
            Outcome::NotModified
        );
        assert_eq!(kept(&cache).as_deref(), Some(&body[..]));
        assert_eq!(kept_state(&cache), Some(state(Some("\"v1\""), later)));
        assert_eq!(fixture.calls(), 1);
    }

    #[test]
    fn a_refusal_or_an_error_keeps_the_old_archive() {
        let old = archive(&[entry("aurpaint", "x")]);
        let fresh = archive(&[entry("other", "x")]);
        let replies = [
            (Reply::status(429), Cause::Network("status")),
            (Reply::status(500), Cause::Network("status")),
            (Reply::status(503), Cause::Network("status")),
            (
                Reply::redirect(302, "https://evil.example.org/packages-meta-ext-v1.json.gz"),
                Cause::Network("policy"),
            ),
            (
                Reply::redirect(301, "http://aur.archlinux.org/packages-meta-ext-v1.json.gz"),
                Cause::Network("policy"),
            ),
            (
                Reply::ok(b"not gzip"),
                Cause::Archive(archive::ArchiveError::Gzip),
            ),
        ];
        for (at, (reply, cause)) in replies.into_iter().enumerate() {
            let (_scratch, cache) = sandbox(&format!("aur-fetch-keep-{at}"));
            let (_cells, proof) = browse();
            keep(&cache, &old, &state(Some("\"v1\""), NOW - REFRESH_AFTER));
            let fixture = Arc::new(
                FixtureNet::new()
                    .resolve(HOST, &[PUBLIC])
                    .resolve("evil.example.org", &[PUBLIC])
                    .reply_when(CallKind::AurMeta, URL, Some("\"v1\""), None, reply)
                    .reply(
                        CallKind::AurMeta,
                        "https://evil.example.org/packages-meta-ext-v1.json.gz",
                        Reply::ok(&fresh),
                    )
                    .reply(
                        CallKind::AurMeta,
                        "http://aur.archlinux.org/packages-meta-ext-v1.json.gz",
                        Reply::ok(&fresh),
                    ),
            );
            let net = Net::Fixture(Arc::clone(&fixture));
            let outcome = fetch(&cache, Some(&proof), Some(&net), NOW);
            assert_eq!(outcome, Outcome::Failed(cause), "{at}");
            assert_eq!(kept(&cache).as_deref(), Some(&old[..]), "{at}");
            assert_eq!(
                kept_state(&cache),
                Some(state(Some("\"v1\""), NOW - REFRESH_AFTER)),
                "{at}"
            );
            assert!(
                fixture.seen().iter().all(|hop| hop.url == URL),
                "{at}: nothing asked of another host or over http"
            );
        }
    }

    #[test]
    fn the_proof_is_read_again_when_the_request_runs() {
        let (_scratch, cache) = sandbox("aur-fetch-reread");
        let (cells, proof) = browse();
        let (fixture, net) = net(Reply::ok(&archive(&[])));
        cells.update(
            &EffectiveConfig {
                config: StoreConfig::default(),
                locks: LockState::Free,
                problems: Problems::default(),
            },
            None,
        );
        let outcome = fetch(&cache, Some(&proof), Some(&net), NOW);
        assert!(
            matches!(outcome, Outcome::Failed(Cause::Network(_))),
            "{outcome:?}"
        );
        assert_eq!(fixture.calls(), 0);
        assert_eq!(kept(&cache), None);
    }

    #[test]
    fn no_network_or_a_refusing_cache_asks_nothing() {
        let (_scratch, cache) = sandbox("aur-fetch-none");
        let (_cells, proof) = browse();
        assert_eq!(fetch(&cache, Some(&proof), None, NOW), Outcome::NoNetwork);
        let (fixture, net) = net(Reply::ok(&archive(&[])));
        assert_eq!(
            fetch(&CacheDir::Refuse, Some(&proof), Some(&net), NOW),
            Outcome::Refuse
        );
        assert_eq!(fixture.calls(), 0);
    }

    #[test]
    fn a_state_from_the_future_or_without_its_archive_is_stale() {
        let (_scratch, cache) = sandbox("aur-fetch-stale");
        let (_cells, proof) = browse();
        let body = archive(&[entry("aurpaint", "x")]);
        // A clock set back: the state is ahead of now.
        keep(&cache, &body, &state(None, NOW + 3600));
        let (fixture, net) = net(Reply::ok(&body));
        assert_eq!(
            fetch(&cache, Some(&proof), Some(&net), NOW),
            Outcome::Replaced
        );
        // The archive gone, a recent state does not hold the fetch back.
        fs::remove_file(archive_file(&cache)).unwrap();
        assert_eq!(
            fetch(&cache, Some(&proof), Some(&net), NOW + 1),
            Outcome::Replaced
        );
        assert_eq!(fixture.calls(), 2);
    }

    #[test]
    fn the_outcome_words_are_fixed() {
        assert_eq!(Outcome::Off.word(), "off");
        assert_eq!(Outcome::Failed(Cause::Cache).cause(), Some("cache"));
        assert_eq!(
            Outcome::Failed(Cause::Archive(archive::ArchiveError::TooLarge)).cause(),
            Some("too-large")
        );
        assert_eq!(Outcome::Replaced.cause(), None);
    }
}
