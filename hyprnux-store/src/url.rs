//! The URLs the store fetches, each a type built only from what may name
//! it: a mirror from `pacman-conf`'s `Server` values, a Hyprnux asset from
//! its sha256, a screenshot from an AppStream `<image>`, the AUR from
//! validated package names, and the Arch news feed as a constant. A
//! `.flatpakref`'s `Url` is held to Flathub's through the same grammar
//! (`link/flatpakref.rs`).
//!
//! Plain parsing, no network code: the module sits at the crate root (and
//! `net::url` names it), so a build without `net` has it too.
//!
//! **One strict grammar** (RFC 3986, a subset): an absolute `http` or
//! `https` URL of at most [`URL_MAX`] bytes, ASCII only (punycode is fine,
//! raw non-ASCII is refused), no control character or space, no fragment,
//! percent signs followed by two hex digits, the host lower-cased: an LDH
//! DNS name (labels of 1 to 63 bytes, no trailing dot), a dotted IPv4
//! literal or a bracketed IPv6 one (no zone). Then [`UrlRules`] per kind:
//! public kinds take https only, no userinfo, no IP literal and no local
//! name (`localhost`, `*.localhost`, `*.local`, `*.internal`,
//! `*.home.arpa`, a single label, a last label that is a number, which
//! resolvers read as an IPv4 address). The local-name check is a fast
//! pre-check; the resolved-address check (`net::resolve`) is the
//! defence.

use std::fmt;
use std::net::{Ipv4Addr, Ipv6Addr};

use crate::ident::{PackageFileName, PackageName, RepoName, Sha256Hex};

/// The longest URL accepted.
pub const URL_MAX: usize = 2048;

/// The Arch Linux news feed, the only URL of its kind.
pub const NEWS_URL: &str = "https://archlinux.org/feeds/news/";
/// The hosts a news redirect may reach.
pub const NEWS_HOSTS: &[&str] = &["archlinux.org", "www.archlinux.org"];
/// The AUR's one host.
pub const AUR_HOST: &str = "aur.archlinux.org";
/// The AUR metadata archive (gzip'd JSON).
pub const AUR_META_URL: &str = "https://aur.archlinux.org/packages-meta-ext-v1.json.gz";
/// The most names one AUR info query carries.
pub const AUR_INFO_MAX_ARGS: usize = 100;
/// Where the store's own pictures live, by their sha256.
pub const HYPRNUX_ASSETS: &str = "https://repo.hyprnux.org/store/assets/";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scheme {
    Http,
    Https,
}

impl Scheme {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Http => "http",
            Self::Https => "https",
        }
    }

    pub const fn default_port(self) -> u16 {
        match self {
            Self::Http => 80,
            Self::Https => 443,
        }
    }
}

/// A URL's host, lower-cased.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Host {
    Name(String),
    V4(Ipv4Addr),
    V6(Ipv6Addr),
}

impl Host {
    /// As it is written in a URL (an IPv6 literal in brackets).
    pub fn to_url_form(&self) -> String {
        match self {
            Self::Name(name) => name.clone(),
            Self::V4(v4) => v4.to_string(),
            Self::V6(v6) => format!("[{v6}]"),
        }
    }

    pub fn is_ip_literal(&self) -> bool {
        !matches!(self, Self::Name(_))
    }

    pub fn name(&self) -> Option<&str> {
        match self {
            Self::Name(name) => Some(name),
            _ => None,
        }
    }
}

/// Why a text is not a URL the store fetches. No variant carries the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum UrlError {
    #[error("longer than {URL_MAX} bytes")]
    TooLong,
    #[error("not ASCII")]
    NotAscii,
    #[error("a control character or a space")]
    Control,
    #[error("a fragment")]
    Fragment,
    #[error("not an absolute http or https URL")]
    Scheme,
    #[error("no host")]
    NoHost,
    #[error("a malformed host")]
    BadHost,
    #[error("a malformed port")]
    BadPort,
    #[error("a malformed percent escape")]
    BadPercent,
    #[error("a character a URL does not take there")]
    BadChar,
    #[error("a user name or password")]
    Userinfo,
    #[error("an IP address instead of a name")]
    IpLiteral,
    #[error("a local name")]
    LocalName,
    #[error("a port other than the default")]
    Port,
    #[error("a query where none is taken")]
    Query,
    #[error("too many names")]
    TooMany,
    #[error("no name")]
    Empty,
    #[error("not a zstd package file")]
    PackageFile,
}

/// A URL that passed the grammar. Fields are private; [`Url::parse`] is
/// the only way in. `Debug` leaves the userinfo out.
#[derive(Clone, PartialEq, Eq)]
pub struct Url {
    scheme: Scheme,
    userinfo: Option<String>,
    host: Host,
    /// `None` when it is the scheme's default (an explicit default port is
    /// dropped on parse).
    port: Option<u16>,
    /// Starts with `/`.
    path: String,
    query: Option<String>,
}

impl fmt::Debug for Url {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut copy = self.clone();
        if copy.userinfo.is_some() {
            copy.userinfo = Some("<credentials>".into());
        }
        f.write_str(&copy.to_request_string())
    }
}

fn is_unreserved(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~')
}

fn is_sub_delim(byte: u8) -> bool {
    matches!(
        byte,
        b'!' | b'$' | b'&' | b'\'' | b'(' | b')' | b'*' | b'+' | b',' | b';' | b'='
    )
}

/// `text` holds only `allowed` bytes and well-formed percent escapes.
fn check_chars(text: &str, allowed: impl Fn(u8) -> bool) -> Result<(), UrlError> {
    let bytes = text.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        if byte == b'%' {
            let hex = bytes
                .get(index + 1..index + 3)
                .ok_or(UrlError::BadPercent)?;
            if !hex.iter().all(u8::is_ascii_hexdigit) {
                return Err(UrlError::BadPercent);
            }
            index += 3;
            continue;
        }
        if !allowed(byte) {
            return Err(UrlError::BadChar);
        }
        index += 1;
    }
    Ok(())
}

/// `user[:password]`, percent-encoded where needed.
pub(crate) fn check_userinfo(text: &str) -> Result<(), UrlError> {
    check_chars(text, |b| is_unreserved(b) || is_sub_delim(b) || b == b':')
}

fn is_pchar(byte: u8) -> bool {
    is_unreserved(byte) || is_sub_delim(byte) || matches!(byte, b':' | b'@')
}

/// An LDH DNS name, already lower-cased.
fn check_dns_name(name: &str) -> Result<(), UrlError> {
    if name.is_empty() || name.len() > 253 {
        return Err(UrlError::BadHost);
    }
    for label in name.split('.') {
        let bytes = label.as_bytes();
        if bytes.is_empty() || bytes.len() > 63 {
            return Err(UrlError::BadHost);
        }
        if !bytes
            .iter()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'-')
        {
            return Err(UrlError::BadHost);
        }
        if bytes[0] == b'-' || bytes[bytes.len() - 1] == b'-' {
            return Err(UrlError::BadHost);
        }
    }
    Ok(())
}

/// A host as written in a URL: `[v6]`, a dotted IPv4 or a DNS name.
pub(crate) fn parse_host(text: &str) -> Result<Host, UrlError> {
    if let Some(inner) = text.strip_prefix('[') {
        let inner = inner.strip_suffix(']').ok_or(UrlError::BadHost)?;
        return inner
            .parse::<Ipv6Addr>()
            .map(Host::V6)
            .map_err(|_| UrlError::BadHost);
    }
    if let Ok(v4) = text.parse::<Ipv4Addr>() {
        return Ok(Host::V4(v4));
    }
    let lower = text.to_ascii_lowercase();
    check_dns_name(&lower)?;
    Ok(Host::Name(lower))
}

/// Splits `host[:port]`, the port being digits only (1 to 65535).
pub(crate) fn split_host_port(text: &str) -> Result<(&str, Option<u16>), UrlError> {
    let colon = if text.starts_with('[') {
        let close = text.find(']').ok_or(UrlError::BadHost)?;
        match &text[close + 1..] {
            "" => None,
            rest if rest.starts_with(':') => Some(close + 1),
            _ => return Err(UrlError::BadHost),
        }
    } else {
        text.rfind(':')
    };
    let Some(colon) = colon else {
        return Ok((text, None));
    };
    let digits = &text[colon + 1..];
    if digits.is_empty() || digits.len() > 5 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(UrlError::BadPort);
    }
    let port: u16 = digits.parse().map_err(|_| UrlError::BadPort)?;
    if port == 0 {
        return Err(UrlError::BadPort);
    }
    Ok((&text[..colon], Some(port)))
}

impl Url {
    /// The grammar only (see the module docs); a kind's rules come after.
    pub fn parse(text: &str) -> Result<Self, UrlError> {
        if text.len() > URL_MAX {
            return Err(UrlError::TooLong);
        }
        if !text.is_ascii() {
            return Err(UrlError::NotAscii);
        }
        if text
            .bytes()
            .any(|byte| byte.is_ascii_control() || byte == b' ')
        {
            return Err(UrlError::Control);
        }
        if text.contains('#') {
            return Err(UrlError::Fragment);
        }
        let (scheme, rest) = text.split_once("://").ok_or(UrlError::Scheme)?;
        let scheme = match scheme.to_ascii_lowercase().as_str() {
            "http" => Scheme::Http,
            "https" => Scheme::Https,
            _ => return Err(UrlError::Scheme),
        };
        let end = rest.find(['/', '?']).unwrap_or(rest.len());
        let (authority, tail) = rest.split_at(end);
        let (userinfo, host_port) = match authority.rsplit_once('@') {
            Some((userinfo, host_port)) => {
                check_userinfo(userinfo)?;
                (Some(userinfo.to_string()), host_port)
            }
            None => (None, authority),
        };
        if host_port.is_empty() {
            return Err(UrlError::NoHost);
        }
        let (host, port) = split_host_port(host_port)?;
        if host.is_empty() {
            return Err(UrlError::NoHost);
        }
        let host = parse_host(host)?;
        let port = port.filter(|port| *port != scheme.default_port());
        let (path, query) = match tail.split_once('?') {
            Some((path, query)) => (path, Some(query)),
            None => (tail, None),
        };
        check_chars(path, |b| is_pchar(b) || b == b'/')?;
        if let Some(query) = query {
            check_chars(query, |b| is_pchar(b) || b == b'/' || b == b'?')?;
        }
        Ok(Self {
            scheme,
            userinfo,
            host,
            port,
            path: if path.is_empty() {
                "/".to_string()
            } else {
                path.to_string()
            },
            query: query.map(str::to_string),
        })
    }

    pub fn scheme(&self) -> Scheme {
        self.scheme
    }

    pub fn host(&self) -> &Host {
        &self.host
    }

    /// The port connected to, the default included.
    pub fn port(&self) -> u16 {
        self.port.unwrap_or(self.scheme.default_port())
    }

    pub fn has_userinfo(&self) -> bool {
        self.userinfo.is_some()
    }

    pub(crate) fn path(&self) -> &str {
        &self.path
    }

    pub(crate) fn query(&self) -> Option<&str> {
        self.query.as_deref()
    }

    /// `scheme://[userinfo@]host[:port]`: what a relative reference keeps.
    pub(crate) fn origin_string(&self) -> String {
        let mut out = format!("{}://", self.scheme.as_str());
        if let Some(userinfo) = &self.userinfo {
            out.push_str(userinfo);
            out.push('@');
        }
        out.push_str(&self.host.to_url_form());
        if let Some(port) = self.port {
            out.push(':');
            out.push_str(&port.to_string());
        }
        out
    }

    /// The whole URL, userinfo included: for the transport only, never for
    /// a log or an error.
    pub(crate) fn to_request_string(&self) -> String {
        let mut out = self.origin_string();
        out.push_str(&self.path);
        if let Some(query) = &self.query {
            out.push('?');
            out.push_str(query);
        }
        out
    }

    /// Whether `other` names the same host (the port and scheme may
    /// differ).
    pub fn same_host(&self, other: &Url) -> bool {
        self.host == other.host
    }
}

/// What a kind's URLs must be, on top of the grammar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UrlRules {
    pub https_only: bool,
    pub ip_literals: bool,
    pub local_names: bool,
    pub userinfo: bool,
    pub default_port_only: bool,
}

impl UrlRules {
    /// Every public kind.
    pub const PUBLIC: Self = Self {
        https_only: true,
        ip_literals: false,
        local_names: false,
        userinfo: false,
        default_port_only: false,
    };
    /// Screenshots: the default port only.
    pub const MEDIA: Self = Self {
        default_port_only: true,
        ..Self::PUBLIC
    };
    /// A mirror the administrator configured: LAN, `http://`, IP literals
    /// and credentials are theirs to choose.
    pub const ADMIN: Self = Self {
        https_only: false,
        ip_literals: true,
        local_names: true,
        userinfo: true,
        default_port_only: false,
    };

    pub fn check(self, url: &Url) -> Result<(), UrlError> {
        if self.https_only && url.scheme != Scheme::Https {
            return Err(UrlError::Scheme);
        }
        if !self.userinfo && url.userinfo.is_some() {
            return Err(UrlError::Userinfo);
        }
        if !self.ip_literals && url.host.is_ip_literal() {
            return Err(UrlError::IpLiteral);
        }
        if !self.local_names {
            if let Host::Name(name) = &url.host {
                if is_local_name(name) {
                    return Err(UrlError::LocalName);
                }
            }
        }
        if self.default_port_only && url.port.is_some() {
            return Err(UrlError::Port);
        }
        Ok(())
    }
}

/// A name that resolves on this machine or its network, never on the
/// internet: refused for public kinds before any lookup.
fn is_local_name(name: &str) -> bool {
    let Some((_, last)) = name.rsplit_once('.') else {
        // A single label: a search domain or `localhost`.
        return true;
    };
    // `127.1`, `0x7f.1` or `2130706433`-like forms end in a number, which
    // getaddrinfo may read as an IPv4 address.
    let numeric = last.bytes().all(|b| b.is_ascii_digit())
        || (last.starts_with("0x") && last[2..].bytes().all(|b| b.is_ascii_hexdigit()));
    numeric
        || ["localhost", "local", "internal"].contains(&last)
        || name.ends_with(".home.arpa")
        || name == "home.arpa"
}

/// A public https URL (the grammar, then [`UrlRules::PUBLIC`]), as the
/// AUR build's lines carry a source's or a git remote's: written as its
/// request text, read back through both again.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct PublicUrl(Url);

impl PublicUrl {
    pub fn new(url: Url) -> Result<Self, UrlError> {
        UrlRules::PUBLIC.check(&url)?;
        Ok(Self(url))
    }

    pub fn url(&self) -> &Url {
        &self.0
    }
}

impl TryFrom<String> for PublicUrl {
    type Error = UrlError;

    fn try_from(text: String) -> Result<Self, UrlError> {
        Self::new(Url::parse(&text)?)
    }
}

impl From<PublicUrl> for String {
    fn from(url: PublicUrl) -> String {
        url.0.to_request_string()
    }
}

/// One of the two files the store copies per repository: they are
/// replaced together or not at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MirrorFile {
    Db,
    Sig,
}

/// `<server>/<repo>.db` or `.db.sig`, from one `Server` value of
/// `pacman-conf`'s dump (which already expands `$repo`, `$arch` and the
/// mirror list's `Include`). The administrator's configuration: LAN and
/// `http://` are accepted, `file://` is read directly by the caller and
/// never comes here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MirrorUrl {
    url: Url,
    file: MirrorFile,
}

impl MirrorUrl {
    /// `server` as `pacman-conf` prints it. A server with a query is
    /// refused: pacman appends the file name to the text, which would land
    /// inside the query.
    pub fn for_file(server: &str, repo: &RepoName, file: MirrorFile) -> Result<Self, UrlError> {
        let suffix = match file {
            MirrorFile::Db => ".db",
            MirrorFile::Sig => ".db.sig",
        };
        let url = mirror_join(server, &format!("{}{suffix}", repo.as_str()))?;
        Ok(Self { url, file })
    }

    pub fn url(&self) -> &Url {
        &self.url
    }

    pub fn file(&self) -> MirrorFile {
        self.file
    }
}

/// `server` + `/` + `name`, under the administrator's rules: a server
/// with a query is refused (pacman appends the name to the text, which
/// would land inside the query).
fn mirror_join(server: &str, name: &str) -> Result<Url, UrlError> {
    let base = Url::parse(server)?;
    UrlRules::ADMIN.check(&base)?;
    if base.query.is_some() {
        return Err(UrlError::Query);
    }
    let mut path = base.path.trim_end_matches('/').to_string();
    path.push('/');
    path.push_str(name);
    Url::parse(&format!("{}{path}", base.origin_string()))
}

/// `<server>/<file>`: a zstd package of a repository, from one `Server`
/// value of `pacman-conf`'s dump and the database's `%FILENAME%`, as pacman
/// fetches it. The same rules as a [`MirrorUrl`]; the name keeps
/// [`PackageFileName`]'s characters, the `:` of an epoch escaped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MirrorPackageUrl {
    url: Url,
}

impl MirrorPackageUrl {
    /// The suffix the store fetches: a package of another compression is
    /// refused.
    pub const SUFFIX: &'static str = ".pkg.tar.zst";

    pub fn for_package(server: &str, file: &PackageFileName) -> Result<Self, UrlError> {
        if !file.as_str().ends_with(Self::SUFFIX) {
            return Err(UrlError::PackageFile);
        }
        let name = file.as_str().replace(':', "%3A");
        Ok(Self {
            url: mirror_join(server, &name)?,
        })
    }

    pub fn url(&self) -> &Url {
        &self.url
    }
}

/// `https://repo.hyprnux.org/store/assets/<sha256>.webp`, built from the
/// digest alone; the body is checked against it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HyprnuxAssetUrl {
    url: Url,
    digest: Sha256Hex,
}

impl HyprnuxAssetUrl {
    // Kept for its specified caller (architecture §5): the app page pictures.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn for_digest(digest: Sha256Hex) -> Self {
        let text = format!("{HYPRNUX_ASSETS}{}.webp", digest.to_hex());
        let url = Url::parse(&text).expect("the asset URL is a constant and a hex name");
        Self { url, digest }
    }

    pub fn url(&self) -> &Url {
        &self.url
    }

    pub fn digest(&self) -> Sha256Hex {
        self.digest
    }
}

/// A screenshot URL named by AppStream: public https, the default port
/// only. An `http://` one is not fetched (no upgrade attempt).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThirdPartyMediaUrl(Url);

impl ThirdPartyMediaUrl {
    pub fn parse(text: &str) -> Result<Self, UrlError> {
        let url = Url::parse(text)?;
        UrlRules::MEDIA.check(&url)?;
        Ok(Self(url))
    }

    pub fn url(&self) -> &Url {
        &self.0
    }
}

/// `https://aur.archlinux.org/rpc/v5/info?arg[]=…` for 1 to
/// [`AUR_INFO_MAX_ARGS`] validated names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AurInfoQuery(Url);

impl AurInfoQuery {
    // Kept for its specified caller (architecture §5): the AUR source.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn new(names: &[PackageName]) -> Result<Self, UrlError> {
        if names.is_empty() {
            return Err(UrlError::Empty);
        }
        if names.len() > AUR_INFO_MAX_ARGS {
            return Err(UrlError::TooMany);
        }
        let mut text = format!("https://{AUR_HOST}/rpc/v5/info?");
        for (index, name) in names.iter().enumerate() {
            if index > 0 {
                text.push('&');
            }
            text.push_str("arg%5B%5D=");
            // A package name is `[a-z0-9@._+-]`: only `+` means something
            // else in a query.
            text.push_str(&name.as_str().replace('+', "%2B"));
        }
        Ok(Self(Url::parse(&text)?))
    }

    pub fn url(&self) -> &Url {
        &self.0
    }
}

/// The AUR's snapshot of a recipe: cgit's `tar.gz` of the base's git
/// repository at its current head (`docs/architecture.md` section 5).
pub(crate) fn aur_snapshot_url(base: &PackageName) -> Url {
    Url::parse(&format!(
        "https://{AUR_HOST}/cgit/aur.git/snapshot/{}.tar.gz",
        base.as_str().replace('+', "%2B")
    ))
    .expect("a package name makes a valid path")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo(name: &str) -> RepoName {
        name.parse().unwrap()
    }

    #[test]
    fn the_grammar_accepts_ordinary_urls_and_normalises_them() {
        let url = Url::parse("HTTPS://Mirror.Example.ORG:443/core/os/x86_64").unwrap();
        assert_eq!(
            url.to_request_string(),
            "https://mirror.example.org/core/os/x86_64"
        );
        assert_eq!(url.port(), 443);
        let url = Url::parse("http://example.org").unwrap();
        assert_eq!(url.to_request_string(), "http://example.org/");
        let url = Url::parse("https://example.org:8443/a%20b?x=1&y=%2F").unwrap();
        assert_eq!(url.port(), 8443);
        assert_eq!(url.query(), Some("x=1&y=%2F"));
        let url = Url::parse("http://[2001:db8::1]:8080/x").unwrap();
        assert_eq!(url.host(), &Host::V6("2001:db8::1".parse().unwrap()));
        assert_eq!(url.to_request_string(), "http://[2001:db8::1]:8080/x");
        assert!(Url::parse("https://xn--bcher-kva.example/").is_ok());
    }

    #[test]
    fn the_grammar_refuses_what_it_does_not_know() {
        use UrlError::*;
        let long = format!("https://example.org/{}", "a".repeat(URL_MAX));
        for (text, expected) in [
            (long.as_str(), TooLong),
            ("https://bücher.example/", NotAscii),
            ("https://example.org/a b", Control),
            ("https://example.org/a\tb", Control),
            ("https://example.org/\u{7f}", Control),
            ("https://example.org/#top", Fragment),
            ("ftp://example.org/", Scheme),
            ("file:///etc/passwd", Scheme),
            ("example.org/path", Scheme),
            ("https:/example.org/", Scheme),
            ("https://", NoHost),
            ("https:///path", NoHost),
            ("https://user@/", NoHost),
            ("https://exa_mple.org/", BadHost),
            ("https://-example.org/", BadHost),
            ("https://example-.org/", BadHost),
            ("https://example..org/", BadHost),
            ("https://example.org./", BadHost),
            ("https://[::1/", BadHost),
            ("https://[fe80::1%25eth0]/", BadHost),
            ("https://example.org:/", BadPort),
            ("https://example.org:0/", BadPort),
            ("https://example.org:65536/", BadPort),
            ("https://example.org:12a/", BadPort),
            ("https://example.org/%zz", BadPercent),
            ("https://example.org/%2", BadPercent),
            ("https://example.org/<x>", BadChar),
            ("https://example.org/a\\b", BadChar),
            ("https://example.org/{x}", BadChar),
            ("https://example.org/?q=\"x\"", BadChar),
            ("https://us er@example.org/", Control),
        ] {
            assert_eq!(Url::parse(text), Err(expected), "{text:?}");
        }
    }

    #[test]
    fn public_rules_refuse_ip_literals_local_names_and_credentials() {
        use UrlError::*;
        for (text, expected) in [
            ("http://archlinux.org/", Scheme),
            ("https://user:pw@archlinux.org/", Userinfo),
            ("https://95.217.163.246/", IpLiteral),
            ("https://[2a01:4f9::1]/", IpLiteral),
            ("https://[::ffff:127.0.0.1]/", IpLiteral),
            ("https://localhost/", LocalName),
            ("https://app.localhost/", LocalName),
            ("https://printer.local/", LocalName),
            ("https://git.internal/", LocalName),
            ("https://nas.home.arpa/", LocalName),
            ("https://intranet/", LocalName),
            ("https://2130706433/", LocalName),
            ("https://127.1/", LocalName),
            ("https://0x7f.1/", LocalName),
            ("https://0x7f000001/", LocalName),
        ] {
            let checked = Url::parse(text).and_then(|url| UrlRules::PUBLIC.check(&url));
            assert_eq!(checked, Err(expected), "{text}");
        }
        // A name whose labels look like numbers but which ends in a word is
        // a name: the resolved address decides.
        for text in [
            "https://archlinux.org/feeds/news/",
            "https://10.0.0.1.example/",
        ] {
            assert!(UrlRules::PUBLIC.check(&Url::parse(text).unwrap()).is_ok());
        }
    }

    #[test]
    fn media_takes_the_default_port_only() {
        assert!(ThirdPartyMediaUrl::parse("https://dl.flathub.org/media/a.png").is_ok());
        assert!(ThirdPartyMediaUrl::parse("https://dl.flathub.org:443/media/a.png").is_ok());
        assert_eq!(
            ThirdPartyMediaUrl::parse("https://dl.flathub.org:8443/media/a.png"),
            Err(UrlError::Port)
        );
        assert_eq!(
            ThirdPartyMediaUrl::parse("http://dl.flathub.org/media/a.png"),
            Err(UrlError::Scheme)
        );
        assert_eq!(
            ThirdPartyMediaUrl::parse("https://192.168.1.10/a.png"),
            Err(UrlError::IpLiteral)
        );
    }

    #[test]
    fn a_mirror_url_comes_from_a_server_value_and_a_repo() {
        let db = MirrorUrl::for_file(
            "https://mirror.example.org/archlinux/core/os/x86_64",
            &repo("core"),
            MirrorFile::Db,
        )
        .unwrap();
        assert_eq!(
            db.url().to_request_string(),
            "https://mirror.example.org/archlinux/core/os/x86_64/core.db"
        );
        let sig = MirrorUrl::for_file(
            "http://192.168.1.5:8080/repo/",
            &repo("hyprnux-core"),
            MirrorFile::Sig,
        )
        .unwrap();
        assert_eq!(
            sig.url().to_request_string(),
            "http://192.168.1.5:8080/repo/hyprnux-core.db.sig"
        );
        // The administrator's own names and credentials are kept.
        let lan = MirrorUrl::for_file(
            "http://user:pw@nas.local/arch",
            &repo("extra"),
            MirrorFile::Db,
        )
        .unwrap();
        assert!(lan.url().has_userinfo());
        assert!(
            !format!("{lan:?}").contains("pw"),
            "Debug hides credentials"
        );
        for (server, expected) in [
            ("https://repo.example.org/x86_64?a=b&c", UrlError::Query),
            ("file:///srv/repo", UrlError::Scheme),
            ("ftp://mirror.example.org/", UrlError::Scheme),
            ("https://mirror.example.org/é", UrlError::NotAscii),
        ] {
            assert_eq!(
                MirrorUrl::for_file(server, &repo("core"), MirrorFile::Db),
                Err(expected),
                "{server}"
            );
        }
    }

    #[test]
    fn a_package_url_is_the_server_and_the_file_name() {
        let file = |name: &str| name.parse::<PackageFileName>().unwrap();
        let data = file("archlinux-appstream-data-20260910-1-any.pkg.tar.zst");
        let url = MirrorPackageUrl::for_package(
            "https://mirror.example.org/archlinux/extra/os/x86_64/",
            &data,
        )
        .unwrap();
        assert_eq!(
            url.url().to_request_string(),
            "https://mirror.example.org/archlinux/extra/os/x86_64/\
             archlinux-appstream-data-20260910-1-any.pkg.tar.zst"
        );
        // The administrator's LAN mirror; an epoch's `:` is escaped.
        let epoch = MirrorPackageUrl::for_package(
            "http://192.168.1.5:8080/repo",
            &file("archlinux-appstream-data-1:20260910-1-any.pkg.tar.zst"),
        )
        .unwrap();
        assert_eq!(
            epoch.url().to_request_string(),
            "http://192.168.1.5:8080/repo/archlinux-appstream-data-1%3A20260910-1-any.pkg.tar.zst"
        );
        for (server, expected) in [
            ("https://repo.example.org/x86_64?a=b", UrlError::Query),
            ("file:///srv/repo", UrlError::Scheme),
            ("ftp://mirror.example.org/", UrlError::Scheme),
        ] {
            assert_eq!(
                MirrorPackageUrl::for_package(server, &data),
                Err(expected),
                "{server}"
            );
        }
        // Another compression is not fetched.
        assert_eq!(
            MirrorPackageUrl::for_package(
                "https://mirror.example.org/extra",
                &file("archlinux-appstream-data-20260910-1-any.pkg.tar.xz"),
            ),
            Err(UrlError::PackageFile)
        );
    }

    #[test]
    fn the_fixed_urls_parse_under_the_public_rules() {
        for text in [NEWS_URL, AUR_META_URL] {
            UrlRules::PUBLIC.check(&Url::parse(text).unwrap()).unwrap();
        }
        let digest: Sha256Hex = "ab".repeat(32).parse().unwrap();
        let asset = HyprnuxAssetUrl::for_digest(digest);
        assert_eq!(
            asset.url().to_request_string(),
            format!(
                "https://repo.hyprnux.org/store/assets/{}.webp",
                "ab".repeat(32)
            )
        );
        UrlRules::PUBLIC.check(asset.url()).unwrap();
        assert!("AB".repeat(32).parse::<Sha256Hex>().is_err());
        assert!("ab".parse::<Sha256Hex>().is_err());
    }

    #[test]
    fn an_aur_info_query_encodes_its_names() {
        let names: Vec<PackageName> = ["yay", "lib32-gtk+"]
            .iter()
            .map(|n| n.parse().unwrap())
            .collect();
        let query = AurInfoQuery::new(&names).unwrap();
        assert_eq!(
            query.url().to_request_string(),
            "https://aur.archlinux.org/rpc/v5/info?arg%5B%5D=yay&arg%5B%5D=lib32-gtk%2B"
        );
        assert_eq!(AurInfoQuery::new(&[]), Err(UrlError::Empty));
        let many: Vec<PackageName> = (0..=AUR_INFO_MAX_ARGS)
            .map(|i| format!("p{i}").parse().unwrap())
            .collect();
        assert_eq!(AurInfoQuery::new(&many), Err(UrlError::TooMany));
        assert!(AurInfoQuery::new(&many[..AUR_INFO_MAX_ARGS]).is_ok());
        let snapshot = aur_snapshot_url(&"yay".parse().unwrap());
        assert_eq!(
            snapshot.to_request_string(),
            "https://aur.archlinux.org/cgit/aur.git/snapshot/yay.tar.gz"
        );
    }

    #[test]
    fn a_public_url_travels_as_its_request_text_and_is_checked_again() {
        let read = |text: &str| serde_json::from_str::<PublicUrl>(text).ok();
        let url = read("\"https://GitHub.com/foo/bar.git\"").unwrap();
        assert_eq!(
            serde_json::to_string(&url).unwrap(),
            "\"https://github.com/foo/bar.git\""
        );
        assert_eq!(
            url.url(),
            &Url::parse("https://github.com/foo/bar.git").unwrap()
        );
        for bad in [
            "\"http://github.com/foo\"",
            "\"https://user:pw@github.com/foo\"",
            "\"https://127.0.0.1/foo\"",
            "\"https://[::1]/foo\"",
            "\"https://localhost/foo\"",
            "\"https://nas.local/foo\"",
            "\"https://router/foo\"",
            "\"https://github.com/foo#main\"",
            "\"git://github.com/foo\"",
            "\"ftp://github.com/foo\"",
            "\"\"",
            "1",
        ] {
            assert_eq!(read(bad), None, "{bad}");
        }
        let long = format!("\"https://a.org/{}\"", "a".repeat(URL_MAX));
        assert_eq!(read(&long), None);
    }
}
