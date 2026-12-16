//! The shared loop, run over `FixtureNet`: redirects, hop rules, caps,
//! conditional GET, proxies, the offline gate, consent and the hash check.
//! Nothing here touches the network.

use std::sync::Arc;

use sha2::{Digest, Sha256};

use super::address::AddressClass;
use super::consent::{AurEnabled, ConsentCells, ImageConsent};
use super::error::{FetchError, PolicyViolation, ProtocolProblem, Refusal, TlsFailure};
use super::fixture::{FixtureFailure, FixtureNet, Reply};
use super::proxy::{ProxyEnv, ProxyKind, ProxyProblem, ProxyVar};
use super::request::{CallKind, Request, MAX_REDIRECTS};
use super::status::{Connectivity, NetStatus};
use super::url::{AurInfoQuery, HyprnuxAssetUrl, MirrorFile, MirrorUrl, ThirdPartyMediaUrl};
use super::validators::{EntityTag, HttpDate, MediaType, Validators};
use super::{Net, NetKind, Outcome, Response};
use crate::backend::types::CancelToken;
use crate::config::{EffectiveConfig, LockState, Problems, RemoteImages, StoreConfig};
use crate::ident::{PackageName, RepoName, Sha256Hex};
use crate::test_support::fixtures_dir;

const MIRROR: &str = "https://mirror.example.org/core/os/x86_64";
const DB: &str = "https://mirror.example.org/core/os/x86_64/core.db";
const SIG: &str = "https://mirror.example.org/core/os/x86_64/core.db.sig";
const NEWS: &str = "https://archlinux.org/feeds/news/";
const WWW_NEWS: &str = "https://www.archlinux.org/feeds/news/";
const MEDIA: &str = "https://img.example.org/shot.png";
/// A public address picked by hand.
const PUBLIC: &str = "93.184.215.14";

fn repo() -> RepoName {
    "core".parse().unwrap()
}

fn mirror(server: &str, file: MirrorFile) -> Request {
    Request::mirror(MirrorUrl::for_file(server, &repo(), file).unwrap(), None)
}

fn db() -> Request {
    mirror(MIRROR, MirrorFile::Db)
}

fn sig() -> Request {
    mirror(MIRROR, MirrorFile::Sig)
}

fn base() -> FixtureNet {
    FixtureNet::new()
        .resolve("mirror.example.org", &[PUBLIC])
        .resolve("cdn.example.org", &[PUBLIC])
        .resolve("archlinux.org", &[PUBLIC])
        .resolve("www.archlinux.org", &[PUBLIC])
        .resolve("img.example.org", &[PUBLIC])
        .resolve("repo.hyprnux.org", &[PUBLIC])
}

fn fetch(net: &Arc<FixtureNet>, request: &Request) -> Result<Response, FetchError> {
    Net::Fixture(net.clone()).fetch(request, &CancelToken::new())
}

fn body(response: Response) -> Vec<u8> {
    match response.outcome {
        Outcome::Fresh(body) => body.as_bytes().to_vec(),
        Outcome::NotModified => panic!("a 304 where a body was expected"),
    }
}

fn config(remote: RemoteImages, aur: bool) -> EffectiveConfig {
    let mut config = StoreConfig::default();
    config.images.remote = remote;
    config.sources.aur.enabled = aur;
    EffectiveConfig {
        config,
        locks: LockState::Free,
        problems: Problems::default(),
    }
}

fn images_on() -> (ConsentCells, ImageConsent) {
    let cells = ConsentCells::new();
    cells.update(&config(RemoteImages::On, false), None);
    let consent = cells.image_consent().unwrap();
    (cells, consent)
}

fn aur_on() -> (ConsentCells, AurEnabled) {
    let cells = ConsentCells::new();
    cells.update(&config(RemoteImages::Off, true), None);
    let aur = cells.aur_enabled().unwrap();
    (cells, aur)
}

fn media(url: &str) -> Request {
    let (_cells, consent) = images_on();
    Request::media(ThirdPartyMediaUrl::parse(url).unwrap(), &consent)
}

fn env(vars: &[(&str, &str)]) -> ProxyEnv {
    let vars: Vec<(String, String)> = vars
        .iter()
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .collect();
    ProxyEnv::from_lookup(move |name| {
        vars.iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.clone())
    })
}

// --- Redirects --------------------------------------------------------

/// A chain of `count` redirects from the database URL, then a body.
fn chain(count: usize) -> FixtureNet {
    let mut net = base();
    let mut from = DB.to_string();
    for step in 1..=count {
        let to = format!("{MIRROR}/r{step}");
        net = net.reply(CallKind::MirrorDb, &from, Reply::redirect(302, &to));
        from = to;
    }
    net.reply(CallKind::MirrorDb, &from, Reply::ok(b"db"))
}

#[test]
fn five_redirects_are_followed_and_a_sixth_is_refused() {
    let net = Arc::new(chain(usize::from(MAX_REDIRECTS)));
    let response = fetch(&net, &db()).unwrap();
    assert_eq!(response.hops, MAX_REDIRECTS);
    assert_eq!(body(response), b"db");

    let net = Arc::new(chain(usize::from(MAX_REDIRECTS) + 1));
    assert_eq!(
        fetch(&net, &db()),
        Err(FetchError::Policy(PolicyViolation::TooManyRedirects))
    );
    // The sixth redirect's target is never asked for.
    assert_eq!(net.calls(), usize::from(MAX_REDIRECTS) + 1);
}

#[test]
fn a_redirect_from_https_to_http_is_refused() {
    let net = Arc::new(base().reply(
        CallKind::MirrorDb,
        DB,
        Reply::redirect(301, "http://mirror.example.org/core.db"),
    ));
    assert_eq!(
        fetch(&net, &db()),
        Err(FetchError::Policy(PolicyViolation::Downgrade))
    );
    assert_eq!(net.calls(), 1);
}

#[test]
fn an_http_mirror_the_administrator_chose_is_fetched() {
    let url = "http://192.168.1.10:8080/core/os/x86_64/core.db";
    let net = Arc::new(FixtureNet::new().reply(CallKind::MirrorDb, url, Reply::ok(b"lan")));
    let request = mirror("http://192.168.1.10:8080/core/os/x86_64", MirrorFile::Db);
    assert_eq!(body(fetch(&net, &request).unwrap()), b"lan");
}

#[test]
fn a_mirror_redirect_to_another_host_gets_the_public_rules() {
    // Another host: https and public addresses only.
    let net = Arc::new(
        base()
            .resolve("lan.example.org", &["192.168.1.10"])
            .reply(
                CallKind::MirrorDb,
                DB,
                Reply::redirect(302, "https://lan.example.org/core.db"),
            )
            .reply(
                CallKind::MirrorDb,
                "https://lan.example.org/core.db",
                Reply::ok(b"x"),
            ),
    );
    assert_eq!(
        fetch(&net, &db()),
        Err(FetchError::Policy(PolicyViolation::NonPublicAddress(
            AddressClass::Private
        )))
    );
    let net = Arc::new(base().reply(
        CallKind::MirrorDb,
        DB,
        Reply::redirect(302, "https://10.0.0.1/core.db"),
    ));
    assert_eq!(
        fetch(&net, &db()),
        Err(FetchError::Policy(PolicyViolation::IpLiteral))
    );
}

#[test]
fn the_news_feed_stays_on_its_two_hosts() {
    let net = Arc::new(
        base()
            .reply(CallKind::ArchNews, NEWS, Reply::redirect(301, WWW_NEWS))
            .reply(CallKind::ArchNews, WWW_NEWS, Reply::ok(b"<rss/>")),
    );
    let response = fetch(&net, &Request::arch_news(Validators::none())).unwrap();
    assert_eq!(response.hops, 1);

    let net = Arc::new(base().reply(
        CallKind::ArchNews,
        NEWS,
        Reply::redirect(302, "https://news.example.org/feed"),
    ));
    assert_eq!(
        fetch(&net, &Request::arch_news(Validators::none())),
        Err(FetchError::Policy(PolicyViolation::HostNotAllowed))
    );
    assert_eq!(net.calls(), 1);
}

#[test]
fn a_screenshot_host_that_resolves_inside_is_refused() {
    // Rebinding: a public name answering a private or loopback address.
    for (address, class) in [
        ("10.0.0.5", AddressClass::Private),
        ("127.0.0.1", AddressClass::Loopback),
        ("::1", AddressClass::Loopback),
        ("169.254.169.254", AddressClass::LinkLocal),
    ] {
        let net = Arc::new(
            FixtureNet::new()
                .resolve("img.example.org", &[address])
                .reply(CallKind::ThirdPartyMedia, MEDIA, Reply::ok(b"png")),
        );
        assert_eq!(
            fetch(&net, &media(MEDIA)),
            Err(FetchError::Policy(PolicyViolation::NonPublicAddress(class))),
            "{address}"
        );
    }
    // One bad address among good ones refuses the name.
    let net = Arc::new(
        FixtureNet::new()
            .resolve("img.example.org", &[PUBLIC, "192.168.0.2"])
            .reply(CallKind::ThirdPartyMedia, MEDIA, Reply::ok(b"png")),
    );
    assert!(matches!(
        fetch(&net, &media(MEDIA)),
        Err(FetchError::Policy(PolicyViolation::NonPublicAddress(_)))
    ));
    // A redirect to such a host, the same.
    let net = Arc::new(base().resolve("inside.example.org", &["10.9.9.9"]).reply(
        CallKind::ThirdPartyMedia,
        MEDIA,
        Reply::redirect(302, "https://inside.example.org/a.png"),
    ));
    assert!(matches!(
        fetch(&net, &media(MEDIA)),
        Err(FetchError::Policy(PolicyViolation::NonPublicAddress(_)))
    ));
}

#[test]
fn a_screenshot_redirect_to_another_port_or_an_address_is_refused() {
    for (location, why) in [
        ("https://img.example.org:8443/a.png", PolicyViolation::Port),
        ("https://203.0.113.9/a.png", PolicyViolation::IpLiteral),
        ("https://intranet/a.png", PolicyViolation::HostNotAllowed),
    ] {
        let net = Arc::new(base().reply(
            CallKind::ThirdPartyMedia,
            MEDIA,
            Reply::redirect(302, location),
        ));
        assert_eq!(
            fetch(&net, &media(MEDIA)),
            Err(FetchError::Policy(why)),
            "{location}"
        );
    }
}

fn asset(bytes: &[u8]) -> (Request, String) {
    let digest = Sha256Hex::from_bytes(Sha256::digest(bytes).into());
    let url = HyprnuxAssetUrl::for_digest(digest);
    let text = url.url().to_request_string();
    let (_cells, consent) = images_on();
    (Request::hyprnux_asset(url, &consent), text)
}

#[test]
fn a_hyprnux_asset_follows_no_redirect_and_is_checked_against_its_name() {
    let (request, url) = asset(b"webp bytes");
    let net = Arc::new(base().reply(
        CallKind::HyprnuxAsset,
        &url,
        Reply::redirect(302, "https://repo.hyprnux.org/elsewhere.webp"),
    ));
    assert_eq!(
        fetch(&net, &request),
        Err(FetchError::Policy(PolicyViolation::TooManyRedirects))
    );

    let net = Arc::new(base().reply(CallKind::HyprnuxAsset, &url, Reply::ok(b"other bytes")));
    assert_eq!(fetch(&net, &request), Err(FetchError::HashMismatch));

    let net = Arc::new(base().reply(CallKind::HyprnuxAsset, &url, Reply::ok(b"webp bytes")));
    assert_eq!(body(fetch(&net, &request).unwrap()), b"webp bytes");
}

#[test]
fn a_missing_or_unreadable_location_is_refused() {
    let net = Arc::new(base().reply(CallKind::MirrorDb, DB, Reply::status(302)));
    assert_eq!(
        fetch(&net, &db()),
        Err(FetchError::Policy(PolicyViolation::BadLocation))
    );
    for location in ["https://[::1", "https://mirror.example.org/a b", "\u{7f}x"] {
        let net = Arc::new(base().reply(CallKind::MirrorDb, DB, Reply::redirect(302, location)));
        assert_eq!(
            fetch(&net, &db()),
            Err(FetchError::Policy(PolicyViolation::BadLocation)),
            "{location:?}"
        );
    }
    let net = Arc::new(base().reply(
        CallKind::MirrorDb,
        DB,
        Reply::redirect(302, "ftp://mirror.example.org/core.db"),
    ));
    assert_eq!(
        fetch(&net, &db()),
        Err(FetchError::Policy(PolicyViolation::Scheme))
    );
}

#[test]
fn mirror_credentials_stay_on_their_host() {
    let server = "https://user:secret@mirror.example.org/core/os/x86_64";
    let start = "https://user:secret@mirror.example.org/core/os/x86_64/core.db";
    // A relative redirect keeps the authority, credentials included.
    let net = Arc::new(
        base()
            .reply(
                CallKind::MirrorDb,
                start,
                Reply::redirect(302, "/mirror/core.db"),
            )
            .reply(
                CallKind::MirrorDb,
                "https://user:secret@mirror.example.org/mirror/core.db",
                Reply::ok(b"db"),
            ),
    );
    assert!(fetch(&net, &mirror(server, MirrorFile::Db)).is_ok());

    // An absolute one to another host carries none.
    let net = Arc::new(
        base()
            .reply(
                CallKind::MirrorDb,
                start,
                Reply::redirect(302, "https://cdn.example.org/core.db"),
            )
            .reply(
                CallKind::MirrorDb,
                "https://cdn.example.org/core.db",
                Reply::ok(b"db"),
            ),
    );
    assert!(fetch(&net, &mirror(server, MirrorFile::Db)).is_ok());
    let seen = net.seen();
    assert!(!seen[1].url.contains("secret"));

    // And a redirect cannot add any.
    let net = Arc::new(base().reply(
        CallKind::MirrorDb,
        DB,
        Reply::redirect(302, "https://a:b@cdn.example.org/core.db"),
    ));
    assert_eq!(
        fetch(&net, &db()),
        Err(FetchError::Policy(PolicyViolation::BadLocation))
    );
}

// --- Caps -------------------------------------------------------------

const SIG_CAP: u64 = CallKind::MirrorSig.limits().body_max;

#[test]
fn an_announced_length_over_the_cap_is_refused_before_reading() {
    // Reading the body would give the I/O error instead.
    let reply = Reply::status(200)
        .header("content-length", &(SIG_CAP + 1).to_string())
        .then(FixtureFailure::Io);
    let net = Arc::new(base().reply(CallKind::MirrorSig, SIG, reply));
    assert_eq!(
        fetch(&net, &sig()),
        Err(FetchError::TooLarge { cap: SIG_CAP })
    );
}

#[test]
fn a_streamed_body_over_the_cap_is_refused() {
    let over = vec![b's'; usize::try_from(SIG_CAP).unwrap() + 1];
    let net = Arc::new(base().reply(CallKind::MirrorSig, SIG, Reply::status(200).body(&over)));
    assert_eq!(
        fetch(&net, &sig()),
        Err(FetchError::TooLarge { cap: SIG_CAP })
    );
}

#[test]
fn a_body_of_exactly_the_cap_is_accepted() {
    let exact = vec![b's'; usize::try_from(SIG_CAP).unwrap()];
    let net = Arc::new(base().reply(CallKind::MirrorSig, SIG, Reply::ok(&exact)));
    assert_eq!(body(fetch(&net, &sig()).unwrap()).len() as u64, SIG_CAP);
    let net = Arc::new(base().reply(CallKind::MirrorSig, SIG, Reply::status(200).body(&exact)));
    assert_eq!(body(fetch(&net, &sig()).unwrap()).len() as u64, SIG_CAP);
}

#[test]
fn oversized_headers_compression_and_short_bodies_are_refused() {
    let long = "x".repeat(super::request::HEADER_MAX);
    let net = Arc::new(base().reply(
        CallKind::MirrorSig,
        SIG,
        Reply::ok(b"sig").header("x-padding", &long),
    ));
    assert_eq!(
        fetch(&net, &sig()),
        Err(FetchError::Protocol(ProtocolProblem::HeadersTooLarge))
    );

    let net = Arc::new(base().reply(
        CallKind::MirrorSig,
        SIG,
        Reply::ok(b"sig").header("content-encoding", "gzip"),
    ));
    assert_eq!(
        fetch(&net, &sig()),
        Err(FetchError::Protocol(ProtocolProblem::ContentEncoding))
    );

    let short = Reply::status(200)
        .header("content-length", "10")
        .body(b"short");
    let net = Arc::new(base().reply(CallKind::MirrorSig, SIG, short));
    assert_eq!(
        fetch(&net, &sig()),
        Err(FetchError::Protocol(ProtocolProblem::Truncated))
    );
}

#[test]
fn a_stall_after_the_bytes_fails_the_request_and_marks_it_unreachable() {
    let net = Arc::new(base().reply(
        CallKind::MirrorSig,
        SIG,
        Reply::status(200).body(b"sig").then(FixtureFailure::Stall),
    ));
    assert_eq!(fetch(&net, &sig()), Err(FetchError::Stalled));
    assert!(net.status().snapshot().unreachable);
}

// --- Conditional GET --------------------------------------------------

fn date() -> HttpDate {
    HttpDate::parse("Thu, 01 Oct 2026 08:00:00 GMT").unwrap()
}

#[test]
fn an_unasked_not_modified_is_refused() {
    let net = Arc::new(base().reply(CallKind::ArchNews, NEWS, Reply::status(304)));
    assert_eq!(
        fetch(&net, &Request::arch_news(Validators::none())),
        Err(FetchError::Protocol(ProtocolProblem::UnaskedNotModified))
    );
}

#[test]
fn the_news_feed_asks_with_the_version_last_read() {
    let previous = Validators {
        etag: EntityTag::parse("\"feed-1\""),
        last_modified: Some(date()),
    };
    let net = Arc::new(base().reply_when(
        CallKind::ArchNews,
        NEWS,
        Some("\"feed-1\""),
        Some(&date().to_header()),
        Reply::status(304),
    ));
    let response = fetch(&net, &Request::arch_news(previous.clone())).unwrap();
    assert_eq!(response.outcome, Outcome::NotModified);
    // The 304 named no validator: the request's stand.
    assert_eq!(response.validators, previous);

    let net = Arc::new(base().reply_when(
        CallKind::ArchNews,
        NEWS,
        Some("\"feed-1\""),
        Some(&date().to_header()),
        Reply::status(304).header("etag", "\"feed-1b\""),
    ));
    let response = fetch(&net, &Request::arch_news(previous)).unwrap();
    assert_eq!(response.validators.etag, EntityTag::parse("\"feed-1b\""));
}

#[test]
fn the_database_asks_with_its_time_and_the_signature_never_asks() {
    let url = MirrorUrl::for_file(MIRROR, &repo(), MirrorFile::Db).unwrap();
    let net = Arc::new(base().reply_when(
        CallKind::MirrorDb,
        DB,
        None,
        Some(&date().to_header()),
        Reply::status(304),
    ));
    let response = fetch(&net, &Request::mirror(url, Some(date()))).unwrap();
    assert_eq!(response.outcome, Outcome::NotModified);

    let url = MirrorUrl::for_file(MIRROR, &repo(), MirrorFile::Sig).unwrap();
    let net = Arc::new(base().reply(CallKind::MirrorSig, SIG, Reply::ok(b"sig")));
    assert!(fetch(&net, &Request::mirror(url, Some(date()))).is_ok());
    let names: Vec<&str> = net.seen()[0]
        .headers
        .iter()
        .map(|(name, _)| *name)
        .collect();
    assert_eq!(names, ["User-Agent", "Accept", "Accept-Encoding"]);
}

#[test]
fn the_header_set_is_closed() {
    let net = Arc::new(base().reply(CallKind::MirrorDb, DB, Reply::ok(b"db")));
    fetch(&net, &db()).unwrap();
    let headers = &net.seen()[0].headers;
    assert_eq!(headers[0].0, "User-Agent");
    assert!(headers[0].1.starts_with("hyprnux-store/"));
    assert_eq!(headers[2], ("Accept-Encoding", "identity".to_string()));
    assert_eq!(headers.len(), 3);
}

// --- Failures and the next server ---------------------------------------

#[test]
fn a_failed_mirror_lets_the_caller_try_the_next() {
    let other = "https://cdn.example.org/core/os/x86_64";
    let net = Arc::new(
        base()
            .fail(CallKind::MirrorDb, DB, FixtureFailure::TlsUnknownIssuer)
            .reply(
                CallKind::MirrorDb,
                "https://cdn.example.org/core/os/x86_64/core.db",
                Reply::ok(b"db"),
            ),
    );
    let mut last = None;
    for server in [MIRROR, other] {
        match fetch(&net, &mirror(server, MirrorFile::Db)) {
            Ok(response) => {
                last = Some(Ok(response));
                break;
            }
            Err(error) if error.tries_next_server() => last = Some(Err(error)),
            Err(error) => panic!("{error:?} stopped the round"),
        }
    }
    assert_eq!(body(last.unwrap().unwrap()), b"db");
    assert_eq!(net.calls(), 2);
    assert!(FetchError::Tls(TlsFailure::UnknownIssuer).tries_next_server());
    assert!(FetchError::Status(404).tries_next_server());
    assert!(!FetchError::Offline.tries_next_server());
}

#[test]
fn an_unmatched_hop_or_an_undeclared_name_is_refused() {
    let net = Arc::new(base());
    assert_eq!(
        fetch(&net, &db()),
        Err(FetchError::Refused(Refusal::NoFixture(CallKind::MirrorDb)))
    );
    let net = Arc::new(FixtureNet::new().reply(CallKind::MirrorDb, DB, Reply::ok(b"db")));
    assert_eq!(
        fetch(&net, &db()),
        Err(FetchError::Refused(Refusal::NoFixture(CallKind::MirrorDb)))
    );
    // A conditional hop matches only its own exchange.
    let net = Arc::new(base().reply(CallKind::ArchNews, NEWS, Reply::ok(b"<rss/>")));
    let previous = Validators {
        etag: EntityTag::parse("\"feed-1\""),
        last_modified: None,
    };
    assert_eq!(
        fetch(&net, &Request::arch_news(previous)),
        Err(FetchError::Refused(Refusal::NoFixture(CallKind::ArchNews)))
    );
}

#[test]
fn any_other_status_is_an_error() {
    for status in [204, 206, 403, 404, 500, 503] {
        let net = Arc::new(base().reply(CallKind::MirrorDb, DB, Reply::status(status)));
        assert_eq!(fetch(&net, &db()), Err(FetchError::Status(status)));
    }
}

#[test]
fn a_cancelled_request_sends_nothing() {
    let net = Arc::new(base().reply(CallKind::MirrorDb, DB, Reply::ok(b"db")));
    let cancel = CancelToken::new();
    cancel.cancel();
    assert_eq!(
        Net::Fixture(net.clone()).fetch(&db(), &cancel),
        Err(FetchError::Cancelled)
    );
    assert_eq!(net.calls(), 0);
}

// --- Proxies ----------------------------------------------------------

#[test]
fn an_unusable_proxy_refuses_before_any_hop() {
    for (value, kind) in [
        ("socks5://proxy.example.org:1080", ProxyKind::Socks),
        ("https://proxy.example.org:3128", ProxyKind::Https),
        (
            "pac+http://proxy.example.org/wpad.dat",
            ProxyKind::OtherScheme,
        ),
    ] {
        let net = Arc::new(base().with_proxies(env(&[("https_proxy", value)])).reply(
            CallKind::MirrorDb,
            DB,
            Reply::ok(b"db"),
        ));
        assert_eq!(
            fetch(&net, &db()),
            Err(FetchError::ProxyUnsupported(ProxyProblem {
                var: ProxyVar::HttpsLower,
                kind
            })),
            "{value}"
        );
        assert_eq!(net.calls(), 0, "never a direct fallback");
    }
}

#[test]
fn a_proxied_hop_resolves_nothing_here() {
    let net = Arc::new(
        FixtureNet::new()
            .with_proxies(env(&[("https_proxy", "http://proxy.example.org:3128")]))
            .reply(CallKind::ThirdPartyMedia, MEDIA, Reply::ok(b"png")),
    );
    assert!(fetch(&net, &media(MEDIA)).is_ok());
    assert!(net.seen()[0].via_proxy);
}

#[test]
fn a_target_no_proxy_excludes_gets_the_full_address_check() {
    let net = Arc::new(
        FixtureNet::new()
            .with_proxies(env(&[
                ("https_proxy", "http://proxy.example.org:3128"),
                ("no_proxy", "*"),
            ]))
            .resolve("img.example.org", &["10.1.2.3"])
            .reply(CallKind::ThirdPartyMedia, MEDIA, Reply::ok(b"png")),
    );
    assert_eq!(
        fetch(&net, &media(MEDIA)),
        Err(FetchError::Policy(PolicyViolation::NonPublicAddress(
            AddressClass::Private
        )))
    );
    assert!(!net.seen()[0].via_proxy);
}

// --- The offline gate and reachability ----------------------------------

#[test]
fn offline_and_a_captive_portal_stop_before_the_socket() {
    for (connectivity, error) in [
        (Connectivity::None, FetchError::Offline),
        (Connectivity::Portal, FetchError::CaptivePortal),
    ] {
        let status = Arc::new(NetStatus::new());
        status.set_connectivity(connectivity);
        let net = Arc::new(base().with_status(status).reply(
            CallKind::MirrorDb,
            DB,
            Reply::ok(b"db"),
        ));
        assert_eq!(fetch(&net, &db()), Err(error));
        assert_eq!(net.calls(), 0);
    }
    for connectivity in [
        Connectivity::Unknown,
        Connectivity::Limited,
        Connectivity::Full,
    ] {
        let status = Arc::new(NetStatus::new());
        status.set_connectivity(connectivity);
        let net = Arc::new(base().with_status(status).reply(
            CallKind::MirrorDb,
            DB,
            Reply::ok(b"db"),
        ));
        assert!(fetch(&net, &db()).is_ok(), "{connectivity:?}");
    }
}

#[test]
fn unreachable_is_shown_but_never_stops_the_next_attempt() {
    let net = Arc::new(
        base()
            .fail(CallKind::MirrorDb, DB, FixtureFailure::Connect)
            .reply(CallKind::MirrorSig, SIG, Reply::ok(b"sig")),
    );
    assert_eq!(fetch(&net, &db()), Err(FetchError::Connect));
    assert!(net.status().snapshot().unreachable);
    assert!(net.status().snapshot().shows_offline());
    // A retry is tried.
    assert_eq!(fetch(&net, &db()), Err(FetchError::Connect));
    assert_eq!(net.calls(), 2);
    // A success clears it.
    assert!(fetch(&net, &sig()).is_ok());
    assert!(!net.status().snapshot().unreachable);
    // A refusal that reached no server leaves it as it was.
    assert_eq!(fetch(&net, &db()), Err(FetchError::Connect));
    assert!(matches!(
        fetch(&net, &media(MEDIA)),
        Err(FetchError::Refused(_))
    ));
    assert!(net.status().snapshot().unreachable);
    // NetworkManager's next change clears it too.
    net.status().set_connectivity(Connectivity::Full);
    assert!(!net.status().snapshot().unreachable);
}

// --- Consent and the AUR proof ----------------------------------------

#[test]
fn image_consent_is_read_again_when_the_request_runs() {
    let (cells, consent) = images_on();
    let request = Request::media(ThirdPartyMediaUrl::parse(MEDIA).unwrap(), &consent);
    let net = Arc::new(base().reply(CallKind::ThirdPartyMedia, MEDIA, Reply::ok(b"png")));
    assert!(fetch(&net, &request).is_ok());
    cells.update(&config(RemoteImages::Off, false), None);
    assert_eq!(
        fetch(&net, &request),
        Err(FetchError::Refused(Refusal::Consent))
    );
    assert_eq!(net.calls(), 1);
    assert!(cells.image_consent().is_none());
}

#[test]
fn the_aur_is_off_by_default_and_its_proof_is_read_again() {
    let cells = ConsentCells::new();
    cells.update(
        &config(
            RemoteImages::Ask,
            StoreConfig::default().sources.aur.enabled,
        ),
        None,
    );
    assert!(cells.aur_enabled().is_none(), "the AUR is off by default");

    let (cells, aur) = aur_on();
    let name: PackageName = "hello".parse().unwrap();
    let query = AurInfoQuery::new(std::slice::from_ref(&name)).unwrap();
    let url = query.url().to_request_string();
    let request = Request::aur_info(query, &aur);
    let net = Arc::new(
        FixtureNet::new()
            .resolve("aur.archlinux.org", &[PUBLIC])
            .reply(CallKind::AurInfo, &url, Reply::ok(b"{}")),
    );
    assert!(fetch(&net, &request).is_ok());
    let snapshot = Request::aur_snapshot(&crate::ident::AurBase::new(name.clone()), &aur);
    assert_eq!(snapshot.kind(), CallKind::AurSnapshot);
    cells.update(&config(RemoteImages::Off, false), None);
    for request in [request, snapshot] {
        assert_eq!(
            fetch(&net, &request),
            Err(FetchError::Refused(Refusal::SourceOff))
        );
    }
    assert_eq!(net.calls(), 1);
}

#[test]
fn the_aur_archive_needs_the_aur_shown_and_rereads_it() {
    let cells = ConsentCells::new();
    // The AUR turned on is shown: it gives the proof to fetch its archive,
    // and the proof is read again when the request runs.
    cells.update(&config(RemoteImages::Off, true), None);
    let enabled = cells.aur_browse().expect("enabled shows the AUR");
    cells.update(&config(RemoteImages::Off, false), None);
    assert!(!enabled.holds());
    assert!(cells.aur_browse().is_none());
    let mut on = config(RemoteImages::Off, false);
    on.config.sources.aur.browse = true;
    cells.update(&on, None);
    let browse = cells.aur_browse().expect("browse on gives a proof");
    let url = "https://aur.archlinux.org/packages-meta-ext-v1.json.gz";
    let net = Arc::new(
        FixtureNet::new()
            .resolve("aur.archlinux.org", &[PUBLIC])
            .reply(CallKind::AurMeta, url, Reply::ok(b"[]")),
    );
    let request = Request::aur_meta(None, &browse);
    assert_eq!(body(fetch(&net, &request).unwrap()), b"[]");
    cells.update(&config(RemoteImages::Off, false), None);
    assert_eq!(
        fetch(&net, &request),
        Err(FetchError::Refused(Refusal::SourceOff))
    );
    assert_eq!(net.calls(), 1);
}

// --- The seam ---------------------------------------------------------

#[test]
fn the_refusing_seam_sends_nothing() {
    assert_eq!(Net::Refuse.kind(), NetKind::Refuse);
    assert_eq!(
        Net::Refuse.fetch(&db(), &CancelToken::new()),
        Err(FetchError::Refused(Refusal::Seam))
    );
}

#[test]
#[should_panic(expected = "Net::real() in a test")]
fn the_real_network_panics_in_a_test() {
    let _ = Net::real(Arc::new(NetStatus::new()));
}

// --- Fixture files ----------------------------------------------------

fn case(name: &str) -> Arc<FixtureNet> {
    Arc::new(FixtureNet::load(&fixtures_dir().join("net").join(name)).unwrap())
}

#[test]
fn the_news_case_follows_its_redirect_to_the_feed() {
    let net = case("news-redirect");
    let response = fetch(&net, &Request::arch_news(Validators::none())).unwrap();
    assert_eq!(response.hops, 1);
    assert_eq!(response.validators.etag, EntityTag::parse("\"feed-2\""));
    assert_eq!(response.validators.last_modified, Some(date()));
    assert_eq!(
        response.content_type,
        MediaType::parse("application/rss+xml")
    );
    let file = std::fs::read(fixtures_dir().join("net/news-redirect/news.xml")).unwrap();
    let Outcome::Fresh(bytes) = response.outcome else {
        panic!("the feed's body");
    };
    assert_eq!(bytes.as_bytes(), file);
    assert_eq!(format!("{bytes:?}"), format!("Body({} bytes)", file.len()));
}

#[test]
fn the_failover_case_reaches_the_second_mirror_directly() {
    let net = case("mirror-failover");
    let first = mirror(
        "https://mirror-a.example.org/core/os/x86_64",
        MirrorFile::Db,
    );
    let second = mirror(
        "https://mirror-b.example.org/core/os/x86_64",
        MirrorFile::Db,
    );
    let signature = mirror(
        "https://mirror-b.example.org/core/os/x86_64",
        MirrorFile::Sig,
    );
    assert_eq!(fetch(&net, &first), Err(FetchError::Connect));
    let response = fetch(&net, &second).unwrap();
    assert_eq!(response.validators.last_modified, Some(date()));
    assert_eq!(body(response), b"not a db 12");
    // The database and its signature are replaced together or not at all:
    // the caller keeps both copies when the signature fails.
    assert_eq!(fetch(&net, &signature), Err(FetchError::Stalled));
    assert!(net.seen().iter().all(|hop| !hop.via_proxy));
}

#[test]
fn every_fixture_case_loads_and_names_its_provenance() {
    let top = fixtures_dir().join("net");
    let mut cases = 0;
    for entry in std::fs::read_dir(&top).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            FixtureNet::load(&path).unwrap();
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            let provenance = std::fs::read_to_string(top.join("PROVENANCE.md")).unwrap();
            assert!(provenance.contains(&format!("`{name}/`")), "{name}");
            cases += 1;
        }
    }
    assert_eq!(cases, 3);
}
