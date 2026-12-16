//! One request: a target built from a typed URL, its call kind, and the
//! version a conditional GET names. Fields are private and each target has
//! one constructor, so the URL, the kind and its limits cannot disagree,
//! and no free-form URL or header can be written. The request headers are
//! a closed set: `User-Agent`, `Accept`, `Accept-Encoding: identity`, and
//! `If-None-Match` / `If-Modified-Since` when a version is known. The
//! client sends no cookie, `Referer`, `Accept-Language` or
//! `Authorization` (a mirror's userinfo is the one exception, on its own
//! host).

use std::time::Duration;

use super::consent::{AurBrowse, AurEnabled, ImageConsent};
use super::error::{PolicyViolation, Refusal};
use super::resolve::AddressRule;
use super::url::{
    AurInfoQuery, HyprnuxAssetUrl, MirrorFile, MirrorPackageUrl, MirrorUrl, ThirdPartyMediaUrl,
    Url, UrlError, UrlRules, AUR_HOST, AUR_META_URL, NEWS_HOSTS, NEWS_URL,
};
use super::validators::{EntityTag, HttpDate, Validators};
use crate::aur::snapshot::SNAPSHOT_MAX_BYTES;
use crate::ident::Sha256Hex;

/// The `User-Agent` of every request (and of a proxy's CONNECT).
pub const USER_AGENT: &str = concat!("hyprnux-store/", env!("CARGO_PKG_VERSION"));
/// Redirects followed at most, for the kinds that follow any.
pub const MAX_REDIRECTS: u8 = 5;
/// The most response header bytes read.
pub const HEADER_MAX: usize = 16 * 1024;
/// Per connection attempt; the library splits it across a name's
/// addresses.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
pub const RESOLVE_TIMEOUT: Duration = Duration::from_secs(15);
/// The longest wait for the next byte, answer or body.
pub const STALL_TIMEOUT: Duration = Duration::from_secs(60);

const KIB: u64 = 1024;
const MIB: u64 = 1024 * KIB;

/// What a request is for. The table of `docs/architecture.md` section 5.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CallKind {
    MirrorDb,
    MirrorSig,
    /// A package of a repository, read in memory (the AppStream data).
    MirrorPackage,
    ArchNews,
    HyprnuxAsset,
    ThirdPartyMedia,
    AurMeta,
    AurInfo,
    /// A recipe's snapshot, for its review (`src/aur/snapshot.rs`).
    AurSnapshot,
}

/// Which hosts a redirect may reach.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HopRule {
    /// A mirror: its own host keeps the administrator's trust; another host
    /// is held to the public rules.
    Mirror,
    /// These hosts only, under the public rules.
    Hosts(&'static [&'static str]),
    /// Any public https host on the default port.
    AnyPublicMedia,
}

/// A kind's bounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub body_max: u64,
    /// Across every hop and the body.
    pub total: Duration,
    pub max_hops: u8,
    pub hops: HopRule,
    pub accept: &'static str,
}

const ASSET_HOSTS: &[&str] = &["repo.hyprnux.org"];
const AUR_HOSTS: &[&str] = &[AUR_HOST];

impl CallKind {
    #[cfg(test)]
    pub const ALL: [Self; 9] = [
        Self::MirrorDb,
        Self::MirrorSig,
        Self::MirrorPackage,
        Self::ArchNews,
        Self::HyprnuxAsset,
        Self::ThirdPartyMedia,
        Self::AurMeta,
        Self::AurInfo,
        Self::AurSnapshot,
    ];

    /// The kind's name in a fixture file.
    #[cfg(test)]
    pub const fn word(self) -> &'static str {
        match self {
            Self::MirrorDb => "mirror-db",
            Self::MirrorSig => "mirror-sig",
            Self::MirrorPackage => "mirror-package",
            Self::ArchNews => "arch-news",
            Self::HyprnuxAsset => "hyprnux-asset",
            Self::ThirdPartyMedia => "third-party-media",
            Self::AurMeta => "aur-meta",
            Self::AurInfo => "aur-info",
            Self::AurSnapshot => "aur-snapshot",
        }
    }

    #[cfg(test)]
    pub fn from_word(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.word() == word)
    }

    pub const fn limits(self) -> Limits {
        const fn limits(
            body_max: u64,
            total: u64,
            max_hops: u8,
            hops: HopRule,
            accept: &'static str,
        ) -> Limits {
            Limits {
                body_max,
                total: Duration::from_secs(total),
                max_hops,
                hops,
                accept,
            }
        }
        match self {
            Self::MirrorDb => limits(64 * MIB, 300, MAX_REDIRECTS, HopRule::Mirror, "*/*"),
            Self::MirrorSig => limits(64 * KIB, 30, MAX_REDIRECTS, HopRule::Mirror, "*/*"),
            Self::MirrorPackage => limits(64 * MIB, 600, MAX_REDIRECTS, HopRule::Mirror, "*/*"),
            Self::ArchNews => limits(
                MIB,
                30,
                MAX_REDIRECTS,
                HopRule::Hosts(NEWS_HOSTS),
                "application/rss+xml, application/xml;q=0.9",
            ),
            Self::HyprnuxAsset => limits(4 * MIB, 30, 0, HopRule::Hosts(ASSET_HOSTS), "image/webp"),
            Self::ThirdPartyMedia => limits(
                8 * MIB,
                30,
                MAX_REDIRECTS,
                HopRule::AnyPublicMedia,
                "image/png, image/jpeg, image/webp",
            ),
            Self::AurMeta => limits(
                32 * MIB,
                300,
                MAX_REDIRECTS,
                HopRule::Hosts(AUR_HOSTS),
                "application/gzip, */*;q=0.1",
            ),
            Self::AurInfo => limits(
                4 * MIB,
                30,
                MAX_REDIRECTS,
                HopRule::Hosts(AUR_HOSTS),
                "application/json",
            ),
            Self::AurSnapshot => limits(
                SNAPSHOT_MAX_BYTES,
                60,
                MAX_REDIRECTS,
                HopRule::Hosts(AUR_HOSTS),
                "application/gzip, */*;q=0.1",
            ),
        }
    }

    /// Whether `url` may be fetched for this kind, the request having
    /// started at `start`, and the address rule it gets. The first URL is
    /// checked too (`url == start`).
    pub(crate) fn allows(self, start: &Url, url: &Url) -> Result<AddressRule, PolicyViolation> {
        let public = |rules: UrlRules| rules.check(url).map_err(violation);
        match self.limits().hops {
            HopRule::Mirror => {
                if url.same_host(start) && url.port() == start.port() {
                    UrlRules::ADMIN.check(url).map_err(violation)?;
                    Ok(AddressRule::AdminTrusted)
                } else {
                    public(UrlRules::PUBLIC)?;
                    Ok(AddressRule::PublicOnly)
                }
            }
            HopRule::Hosts(hosts) => {
                public(UrlRules::PUBLIC)?;
                match url.host().name() {
                    Some(name) if hosts.contains(&name) => Ok(AddressRule::PublicOnly),
                    _ => Err(PolicyViolation::HostNotAllowed),
                }
            }
            HopRule::AnyPublicMedia => {
                public(UrlRules::MEDIA)?;
                Ok(AddressRule::PublicOnly)
            }
        }
    }
}

fn violation(why: UrlError) -> PolicyViolation {
    match why {
        UrlError::Scheme => PolicyViolation::Scheme,
        UrlError::Port => PolicyViolation::Port,
        UrlError::IpLiteral => PolicyViolation::IpLiteral,
        UrlError::LocalName => PolicyViolation::HostNotAllowed,
        UrlError::Userinfo => PolicyViolation::BadLocation,
        _ => PolicyViolation::BadUrl,
    }
}

#[derive(Debug, Clone)]
enum Target {
    Mirror(MirrorUrl),
    MirrorPackage(MirrorPackageUrl),
    ArchNews(Url),
    HyprnuxAsset(HyprnuxAssetUrl, ImageConsent),
    ThirdPartyMedia(ThirdPartyMediaUrl, ImageConsent),
    AurMeta(Url, AurBrowse),
    AurInfo(AurInfoQuery, AurEnabled),
    AurSnapshot(Url, AurEnabled),
}

/// One request; see the module docs.
#[derive(Debug, Clone)]
pub struct Request {
    target: Target,
    conditional: Validators,
}

fn fixed(text: &str) -> Url {
    Url::parse(text).expect("a constant URL")
}

impl Request {
    /// `<repo>.db` with the copy's time, or its `.db.sig` (never
    /// conditional: it is fetched only with a fresh database, and the two
    /// are replaced together or not at all).
    pub fn mirror(url: MirrorUrl, if_modified_since: Option<HttpDate>) -> Self {
        let conditional = match url.file() {
            MirrorFile::Db => Validators {
                etag: None,
                last_modified: if_modified_since,
            },
            MirrorFile::Sig => Validators::none(),
        };
        Self {
            target: Target::Mirror(url),
            conditional,
        }
    }

    /// A package of a mirror (never conditional: its name is its
    /// version).
    pub fn mirror_package(url: MirrorPackageUrl) -> Self {
        Self {
            target: Target::MirrorPackage(url),
            conditional: Validators::none(),
        }
    }

    /// The news feed, with the version last read.
    // Kept for its specified caller (architecture §5): the news check.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn arch_news(previous: Validators) -> Self {
        Self {
            target: Target::ArchNews(fixed(NEWS_URL)),
            conditional: previous,
        }
    }

    /// A Hyprnux picture (immutable, named by its hash: never conditional).
    // Kept for its specified caller (architecture §5): the app page pictures.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn hyprnux_asset(url: HyprnuxAssetUrl, consent: &ImageConsent) -> Self {
        Self {
            target: Target::HyprnuxAsset(url, consent.clone()),
            conditional: Validators::none(),
        }
    }

    /// A screenshot named by AppStream (cached by its URL: never
    /// conditional), for the app page shown (`src/media.rs`).
    pub fn media(url: ThirdPartyMediaUrl, consent: &ImageConsent) -> Self {
        Self {
            target: Target::ThirdPartyMedia(url, consent.clone()),
            conditional: Validators::none(),
        }
    }

    /// The AUR metadata archive, with the entity-tag last read: allowed by
    /// the AUR being shown alone (`browse`, or `enabled`); never a build.
    pub fn aur_meta(previous: Option<EntityTag>, aur: &AurBrowse) -> Self {
        Self {
            target: Target::AurMeta(fixed(AUR_META_URL), aur.clone()),
            conditional: Validators {
                etag: previous,
                last_modified: None,
            },
        }
    }

    /// The AUR's RPC `info` on a few names, for the check of the moment of
    /// an update installed outside the store: allowed by the AUR switch
    /// (`sources.aur.enabled`), never conditional.
    pub fn aur_info(query: AurInfoQuery, aur: &AurEnabled) -> Self {
        Self {
            target: Target::AurInfo(query, aur.clone()),
            conditional: Validators::none(),
        }
    }

    /// A recipe's snapshot, for its review: allowed by the AUR switch
    /// (`sources.aur.enabled`), read again when the request runs.
    pub fn aur_snapshot(base: &crate::ident::AurBase, aur: &AurEnabled) -> Self {
        Self {
            target: Target::AurSnapshot(
                super::url::aur_snapshot_url(base.as_package_name()),
                aur.clone(),
            ),
            conditional: Validators::none(),
        }
    }

    pub fn kind(&self) -> CallKind {
        match &self.target {
            Target::Mirror(url) => match url.file() {
                MirrorFile::Db => CallKind::MirrorDb,
                MirrorFile::Sig => CallKind::MirrorSig,
            },
            Target::MirrorPackage(_) => CallKind::MirrorPackage,
            Target::ArchNews(_) => CallKind::ArchNews,
            Target::HyprnuxAsset(..) => CallKind::HyprnuxAsset,
            Target::ThirdPartyMedia(..) => CallKind::ThirdPartyMedia,
            Target::AurMeta(..) => CallKind::AurMeta,
            Target::AurInfo(..) => CallKind::AurInfo,
            Target::AurSnapshot(..) => CallKind::AurSnapshot,
        }
    }

    pub(crate) fn url(&self) -> &Url {
        match &self.target {
            Target::Mirror(url) => url.url(),
            Target::MirrorPackage(url) => url.url(),
            Target::ArchNews(url) | Target::AurMeta(url, _) => url,
            Target::HyprnuxAsset(url, _) => url.url(),
            Target::ThirdPartyMedia(url, _) => url.url(),
            Target::AurInfo(query, _) => query.url(),
            Target::AurSnapshot(url, _) => url,
        }
    }

    pub fn conditional(&self) -> &Validators {
        &self.conditional
    }

    /// The gate's live answer, read when the request runs.
    pub(crate) fn proof_holds(&self) -> Result<(), Refusal> {
        match &self.target {
            Target::HyprnuxAsset(_, consent) | Target::ThirdPartyMedia(_, consent) => {
                consent.holds().then_some(()).ok_or(Refusal::Consent)
            }
            Target::AurMeta(_, browse) => browse.holds().then_some(()).ok_or(Refusal::SourceOff),
            Target::AurInfo(_, aur) => aur.holds().then_some(()).ok_or(Refusal::SourceOff),
            Target::AurSnapshot(_, aur) => aur.holds().then_some(()).ok_or(Refusal::SourceOff),
            Target::Mirror(_) | Target::MirrorPackage(_) | Target::ArchNews(_) => Ok(()),
        }
    }

    /// The sha256 the body must have.
    pub(crate) fn expected_digest(&self) -> Option<Sha256Hex> {
        match &self.target {
            Target::HyprnuxAsset(url, _) => Some(url.digest()),
            _ => None,
        }
    }

    /// The closed header set, in sending order.
    pub(crate) fn headers(&self) -> Vec<(&'static str, String)> {
        let mut headers = vec![
            ("User-Agent", USER_AGENT.to_string()),
            ("Accept", self.kind().limits().accept.to_string()),
            ("Accept-Encoding", "identity".to_string()),
        ];
        if let Some(etag) = &self.conditional.etag {
            headers.push(("If-None-Match", etag.as_str().to_string()));
        }
        if let Some(date) = self.conditional.last_modified {
            headers.push(("If-Modified-Since", date.to_header()));
        }
        headers
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{EffectiveConfig, LockState, Problems, RemoteImages, StoreConfig};
    use crate::ident::RepoName;
    use crate::net::consent::ConsentCells;
    use crate::net::url::HYPRNUX_ASSETS;

    fn open_cells() -> ConsentCells {
        let mut config = StoreConfig::default();
        config.images.remote = RemoteImages::On;
        config.sources.aur.enabled = true;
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

    fn url(text: &str) -> Url {
        Url::parse(text).unwrap()
    }

    #[test]
    fn every_kind_has_its_word_and_bounds() {
        for kind in CallKind::ALL {
            assert_eq!(CallKind::from_word(kind.word()), Some(kind));
            let limits = kind.limits();
            assert!(limits.body_max > 0 && !limits.total.is_zero());
            assert!(limits.max_hops <= MAX_REDIRECTS);
        }
        assert_eq!(CallKind::HyprnuxAsset.limits().max_hops, 0);
        assert_eq!(CallKind::MirrorDb.limits().body_max, 64 * MIB);
        assert_eq!(CallKind::MirrorSig.limits().body_max, 64 * KIB);
        let package = CallKind::MirrorPackage.limits();
        assert_eq!(package.body_max, 64 * MIB);
        assert_eq!(package.total, Duration::from_secs(600));
        assert_eq!(package.hops, HopRule::Mirror);
        assert_eq!(CallKind::from_word("ftp"), None);
    }

    #[test]
    fn the_header_set_is_closed() {
        let news = Request::arch_news(Validators::from_headers(
            Some("\"abc\""),
            Some("Thu, 01 Oct 2026 12:00:00 GMT"),
        ));
        let names: Vec<_> = news.headers().iter().map(|(name, _)| *name).collect();
        assert_eq!(
            names,
            [
                "User-Agent",
                "Accept",
                "Accept-Encoding",
                "If-None-Match",
                "If-Modified-Since"
            ]
        );
        let headers = news.headers();
        assert!(headers[0].1.starts_with("hyprnux-store/"));
        assert_eq!(headers[2].1, "identity");
        assert_eq!(headers[3].1, "\"abc\"");
        assert_eq!(headers[4].1, "Thu, 01 Oct 2026 12:00:00 GMT");
        let plain = Request::arch_news(Validators::none());
        assert_eq!(plain.headers().len(), 3);
    }

    #[test]
    fn a_signature_is_never_conditional() {
        let repo = RepoName::try_from("core".to_string()).unwrap();
        let date = HttpDate::parse("Thu, 01 Oct 2026 12:00:00 GMT");
        let db = MirrorUrl::for_file("https://m.example.org/core", &repo, MirrorFile::Db).unwrap();
        let sig =
            MirrorUrl::for_file("https://m.example.org/core", &repo, MirrorFile::Sig).unwrap();
        assert_eq!(Request::mirror(db, date).conditional().last_modified, date);
        let sig = Request::mirror(sig, date);
        assert_eq!(sig.kind(), CallKind::MirrorSig);
        assert!(sig.conditional().is_empty());
    }

    #[test]
    fn a_package_is_never_conditional_and_keeps_the_mirror_rule() {
        let file = "archlinux-appstream-data-20260910-1-any.pkg.tar.zst"
            .parse()
            .unwrap();
        let package =
            MirrorPackageUrl::for_package("http://192.168.1.10:8080/extra", &file).unwrap();
        let request = Request::mirror_package(package);
        assert_eq!(request.kind(), CallKind::MirrorPackage);
        assert!(request.conditional().is_empty());
        assert_eq!(request.proof_holds(), Ok(()));
        let start = request.url().clone();
        let kind = CallKind::MirrorPackage;
        assert_eq!(kind.allows(&start, &start), Ok(AddressRule::AdminTrusted));
        assert_eq!(
            kind.allows(&start, &url("https://cdn.example.org/x.pkg.tar.zst")),
            Ok(AddressRule::PublicOnly)
        );
        assert_eq!(
            kind.allows(&start, &url("http://cdn.example.org/x.pkg.tar.zst")),
            Err(PolicyViolation::Scheme)
        );
    }

    #[test]
    fn gated_requests_recheck_their_proof() {
        let cells = open_cells();
        let consent = cells.image_consent().unwrap();
        let aur = cells.aur_enabled().unwrap();
        let media = Request::media(
            ThirdPartyMediaUrl::parse("https://flathub.example/shot.png").unwrap(),
            &consent,
        );
        let info = Request::aur_info(AurInfoQuery::new(&["yay".parse().unwrap()]).unwrap(), &aur);
        let snapshot = Request::aur_snapshot(&"yay".parse().unwrap(), &aur);
        assert_eq!(snapshot.kind(), CallKind::AurSnapshot);
        assert_eq!(media.proof_holds(), Ok(()));
        assert_eq!(info.proof_holds(), Ok(()));
        cells.update(
            &EffectiveConfig {
                config: StoreConfig::default(),
                locks: LockState::Free,
                problems: Problems::default(),
            },
            None,
        );
        assert_eq!(media.proof_holds(), Err(Refusal::Consent));
        assert_eq!(info.proof_holds(), Err(Refusal::SourceOff));
        assert_eq!(snapshot.proof_holds(), Err(Refusal::SourceOff));
        assert_eq!(Request::arch_news(Validators::none()).proof_holds(), Ok(()));
    }

    #[test]
    fn news_hops_stay_on_the_two_arch_hosts() {
        let start = url(NEWS_URL);
        let kind = CallKind::ArchNews;
        assert_eq!(
            kind.allows(&start, &url("https://www.archlinux.org/feeds/news/")),
            Ok(AddressRule::PublicOnly)
        );
        assert_eq!(
            kind.allows(&start, &url("https://evil.example/")),
            Err(PolicyViolation::HostNotAllowed)
        );
        assert_eq!(
            kind.allows(&start, &url("http://archlinux.org/")),
            Err(PolicyViolation::Scheme)
        );
    }

    #[test]
    fn a_mirror_keeps_its_trust_on_its_own_host_only() {
        let start = url("http://192.168.1.10:8080/arch/core.db");
        let kind = CallKind::MirrorDb;
        assert_eq!(kind.allows(&start, &start), Ok(AddressRule::AdminTrusted));
        assert_eq!(
            kind.allows(&start, &url("http://192.168.1.10:8080/other/core.db")),
            Ok(AddressRule::AdminTrusted)
        );
        // Another host, or the same host on another port: public https.
        assert_eq!(
            kind.allows(&start, &url("https://cdn.example.org/core.db")),
            Ok(AddressRule::PublicOnly)
        );
        assert_eq!(
            kind.allows(&start, &url("http://cdn.example.org/core.db")),
            Err(PolicyViolation::Scheme)
        );
        assert_eq!(
            kind.allows(&start, &url("https://10.0.0.1/core.db")),
            Err(PolicyViolation::IpLiteral)
        );
        assert_eq!(
            kind.allows(&start, &url("https://nas.local/core.db")),
            Err(PolicyViolation::HostNotAllowed)
        );
        assert_eq!(
            kind.allows(&start, &url("http://192.168.1.10:9090/core.db")),
            Err(PolicyViolation::Scheme)
        );
    }

    #[test]
    fn media_takes_any_public_https_host_on_443() {
        let start = url("https://flathub.example/a.png");
        let kind = CallKind::ThirdPartyMedia;
        assert_eq!(
            kind.allows(&start, &url("https://cdn.example.net/a.png")),
            Ok(AddressRule::PublicOnly)
        );
        assert_eq!(
            kind.allows(&start, &url("https://cdn.example.net:8443/a.png")),
            Err(PolicyViolation::Port)
        );
        assert_eq!(
            kind.allows(&start, &url("https://localhost/a.png")),
            Err(PolicyViolation::HostNotAllowed)
        );
    }

    #[test]
    fn assets_and_the_aur_have_their_one_host() {
        let asset = HyprnuxAssetUrl::for_digest(Sha256Hex::from_bytes([7; 32]));
        assert!(asset.url().to_request_string().starts_with(HYPRNUX_ASSETS));
        assert_eq!(
            CallKind::HyprnuxAsset.allows(asset.url(), asset.url()),
            Ok(AddressRule::PublicOnly)
        );
        let meta = url(AUR_META_URL);
        assert_eq!(
            CallKind::AurMeta.allows(&meta, &meta),
            Ok(AddressRule::PublicOnly)
        );
        assert_eq!(
            CallKind::AurMeta.allows(&meta, &url("https://archlinux.org/")),
            Err(PolicyViolation::HostNotAllowed)
        );
    }
}
