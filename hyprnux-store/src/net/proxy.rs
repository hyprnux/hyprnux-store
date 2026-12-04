//! The proxy environment, read once at startup (a running process's
//! environment does not change), with the variables curl and pacman read:
//!
//! - https URLs: `https_proxy`, then `HTTPS_PROXY`, `all_proxy`,
//!   `ALL_PROXY`;
//! - http URLs (an administrator's `http://` mirror): the lower-case
//!   `http_proxy` only (the upper-case one is ignored, as by curl: a CGI
//!   server sets it from a request header), then `all_proxy`, `ALL_PROXY`;
//! - `no_proxy`, then `NO_PROXY`: a comma-separated list of `*`, domain
//!   suffixes (`example.org`, `.example.org`, `*.example.org`), IP
//!   addresses and IP networks (`10.0.0.0/8`). A name never matches an
//!   address entry: nothing is resolved to decide.
//!
//! The first variable set (and not empty) is the one used. Only `http://`
//! proxies (or a bare `host[:port]`, port 1080 by default like curl) are
//! used. A SOCKS, `https://` or unreadable value is
//! [`FetchError::ProxyUnsupported`](super::error::FetchError): the store
//! never connects directly instead. No PAC, WPAD or desktop proxy setting
//! is read.
//!
//! A target excluded by `no_proxy` goes direct, with the full address
//! check of its kind ([`super::resolve`]); only the configured proxy's own
//! name skips that check. Credentials never leave this module except into
//! the transport: `Debug` leaves them out and no error carries them.

use std::fmt;
use std::net::IpAddr;

use super::url::{check_userinfo, parse_host, split_host_port, Host, Scheme, Url};
use crate::i18n::{keys, I18n};

/// The port of a proxy value that names none.
const DEFAULT_PROXY_PORT: u16 = 1080;
/// The longest variable value read.
const VALUE_MAX: usize = 4096;
/// The most `no_proxy` entries kept.
const NO_PROXY_MAX: usize = 256;

/// The variables read, in their order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProxyVar {
    HttpsLower,
    HttpsUpper,
    HttpLower,
    AllLower,
    AllUpper,
}

impl ProxyVar {
    pub const fn name(self) -> &'static str {
        match self {
            Self::HttpsLower => "https_proxy",
            Self::HttpsUpper => "HTTPS_PROXY",
            Self::HttpLower => "http_proxy",
            Self::AllLower => "all_proxy",
            Self::AllUpper => "ALL_PROXY",
        }
    }
}

const HTTPS_VARS: [ProxyVar; 4] = [
    ProxyVar::HttpsLower,
    ProxyVar::HttpsUpper,
    ProxyVar::AllLower,
    ProxyVar::AllUpper,
];
const HTTP_VARS: [ProxyVar; 3] = [ProxyVar::HttpLower, ProxyVar::AllLower, ProxyVar::AllUpper];
const NO_PROXY_VARS: [&str; 2] = ["no_proxy", "NO_PROXY"];

/// What kind of proxy value the store cannot use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProxyKind {
    Socks,
    Https,
    OtherScheme,
    Malformed,
}

/// The variable and the kind of its value: all an error says about it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProxyProblem {
    pub var: ProxyVar,
    pub kind: ProxyKind,
}

impl ProxyProblem {
    /// The Advanced sentence: the variable and what it names.
    pub fn text(&self, i18n: &I18n) -> String {
        let key = match self.kind {
            ProxyKind::Socks => keys::NET_ADVANCED_PROXY_SOCKS,
            ProxyKind::Https => keys::NET_ADVANCED_PROXY_HTTPS,
            ProxyKind::OtherScheme => keys::NET_ADVANCED_PROXY_OTHER,
            ProxyKind::Malformed => keys::NET_ADVANCED_PROXY_MALFORMED,
        };
        i18n.t_with(key, &[("variable", self.var.name())])
    }
}

/// An `http://` proxy. `Debug` says whether it has credentials, never
/// which.
#[derive(Clone, PartialEq, Eq)]
pub struct HttpProxy {
    /// The variable it came from.
    var: ProxyVar,
    userinfo: Option<String>,
    host: Host,
    port: u16,
}

impl fmt::Debug for HttpProxy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpProxy")
            .field("var", &self.var)
            .field("host", &self.host)
            .field("port", &self.port)
            .field("credentials", &self.userinfo.is_some())
            .finish()
    }
}

impl HttpProxy {
    pub fn var(&self) -> ProxyVar {
        self.var
    }

    #[cfg(test)]
    pub fn host(&self) -> &Host {
        &self.host
    }

    #[cfg(test)]
    pub fn port(&self) -> u16 {
        self.port
    }

    /// `http://[userinfo@]host:port`, for the transport only.
    pub(crate) fn to_transport_string(&self) -> String {
        let mut out = String::from("http://");
        if let Some(userinfo) = &self.userinfo {
            out.push_str(userinfo);
            out.push('@');
        }
        out.push_str(&self.host.to_url_form());
        out.push(':');
        out.push_str(&self.port.to_string());
        out
    }

    /// Whether `host:port` is this proxy's own authority.
    pub fn is_authority(&self, host: &Host, port: u16) -> bool {
        self.host == *host && self.port == port
    }
}

fn parse_proxy(value: &str, var: ProxyVar) -> Result<HttpProxy, ProxyKind> {
    let value = value.trim();
    if value.len() > VALUE_MAX
        || !value.is_ascii()
        || value.bytes().any(|b| b.is_ascii_control() || b == b' ')
    {
        return Err(ProxyKind::Malformed);
    }
    let rest = match value.split_once("://") {
        Some((scheme, rest)) => match scheme.to_ascii_lowercase().as_str() {
            "http" => rest,
            "https" => return Err(ProxyKind::Https),
            scheme if scheme.starts_with("socks") => return Err(ProxyKind::Socks),
            _ => return Err(ProxyKind::OtherScheme),
        },
        None => value,
    };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(end);
    if !(tail.is_empty() || tail == "/") {
        return Err(ProxyKind::Malformed);
    }
    let (userinfo, host_port) = match authority.rsplit_once('@') {
        Some((userinfo, host_port)) => {
            check_userinfo(userinfo).map_err(|_| ProxyKind::Malformed)?;
            (Some(userinfo.to_string()), host_port)
        }
        None => (None, authority),
    };
    let (host, port) = split_host_port(host_port).map_err(|_| ProxyKind::Malformed)?;
    if host.is_empty() {
        return Err(ProxyKind::Malformed);
    }
    let host = parse_host(host).map_err(|_| ProxyKind::Malformed)?;
    Ok(HttpProxy {
        var,
        userinfo: userinfo.filter(|text| !text.is_empty()),
        host,
        port: port.unwrap_or(DEFAULT_PROXY_PORT),
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Setting {
    Unset,
    Proxy(HttpProxy),
    Unsupported(ProxyProblem),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum NoProxyEntry {
    All,
    Domain(String),
    Address(IpAddr),
    Network(IpAddr, u8),
}

fn prefix_bits(address: IpAddr) -> (u128, u8) {
    match address {
        IpAddr::V4(v4) => (u128::from(u32::from(v4)), 32),
        IpAddr::V6(v6) => (u128::from(v6), 128),
    }
}

fn in_network(address: IpAddr, network: IpAddr, len: u8) -> bool {
    if address.is_ipv4() != network.is_ipv4() {
        return false;
    }
    let (address, width) = prefix_bits(address);
    let (network, _) = prefix_bits(network);
    if len == 0 {
        return true;
    }
    let shift = u32::from(width - len);
    (address >> shift) == (network >> shift)
}

fn parse_no_proxy_entry(entry: &str) -> Option<NoProxyEntry> {
    let entry = entry.trim().to_ascii_lowercase();
    if entry.is_empty() {
        return None;
    }
    if entry == "*" {
        return Some(NoProxyEntry::All);
    }
    if let Some((address, len)) = entry.split_once('/') {
        let address: IpAddr = address.trim_matches(['[', ']']).parse().ok()?;
        let len: u8 = len.parse().ok()?;
        let (_, width) = prefix_bits(address);
        return (len <= width).then_some(NoProxyEntry::Network(address, len));
    }
    if let Ok(address) = entry.trim_matches(['[', ']']).parse::<IpAddr>() {
        return Some(NoProxyEntry::Address(address));
    }
    let name = entry
        .strip_prefix("*.")
        .or_else(|| entry.strip_prefix('.'))
        .unwrap_or(&entry)
        .trim_end_matches('.');
    match parse_host(name) {
        Ok(Host::Name(name)) => Some(NoProxyEntry::Domain(name)),
        _ => None,
    }
}

/// `no_proxy`'s entries; what they match goes direct, checked.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NoProxy(Vec<NoProxyEntry>);

impl NoProxy {
    pub fn parse(value: &str) -> Self {
        if value.len() > VALUE_MAX {
            return Self::default();
        }
        Self(
            value
                .split(',')
                .filter_map(parse_no_proxy_entry)
                .take(NO_PROXY_MAX)
                .collect(),
        )
    }

    pub fn matches(&self, host: &Host) -> bool {
        let address = match host {
            Host::Name(_) => None,
            Host::V4(v4) => Some(IpAddr::V4(*v4)),
            Host::V6(v6) => Some(IpAddr::V6(*v6)),
        };
        self.0.iter().any(|entry| match (entry, host, address) {
            (NoProxyEntry::All, _, _) => true,
            (NoProxyEntry::Domain(domain), Host::Name(name), _) => {
                name == domain
                    || (name.len() > domain.len()
                        && name.ends_with(domain.as_str())
                        && name.as_bytes()[name.len() - domain.len() - 1] == b'.')
            }
            (NoProxyEntry::Address(entry), _, Some(address)) => *entry == address,
            (NoProxyEntry::Network(network, len), _, Some(address)) => {
                in_network(address, *network, *len)
            }
            _ => false,
        })
    }
}

/// How one hop reaches its host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route<'a> {
    /// A direct connection, to addresses the kind's rule checked.
    Direct,
    /// Through this proxy (a CONNECT tunnel); the target is not resolved
    /// here.
    Via(&'a HttpProxy),
}

/// The proxy settings for the whole run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxyEnv {
    https: Setting,
    http: Setting,
    no_proxy: NoProxy,
}

fn first_set<T: Copy>(
    names: &[T],
    name: impl Fn(T) -> &'static str,
    lookup: &impl Fn(&str) -> Option<String>,
) -> Option<(T, String)> {
    names.iter().find_map(|var| {
        lookup(name(*var))
            .filter(|value| !value.trim().is_empty())
            .map(|value| (*var, value))
    })
}

fn setting(vars: &[ProxyVar], lookup: &impl Fn(&str) -> Option<String>) -> Setting {
    match first_set(vars, ProxyVar::name, lookup) {
        None => Setting::Unset,
        Some((var, value)) => match parse_proxy(&value, var) {
            Ok(proxy) => Setting::Proxy(proxy),
            Err(kind) => Setting::Unsupported(ProxyProblem { var, kind }),
        },
    }
}

impl ProxyEnv {
    /// The process environment.
    pub fn from_env() -> Self {
        Self::from_lookup(|name| std::env::var(name).ok())
    }

    /// The variables as `lookup` gives them (the tests' table).
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Self {
        let no_proxy = first_set(&NO_PROXY_VARS, |name| name, &lookup)
            .map(|(_, value)| NoProxy::parse(&value))
            .unwrap_or_default();
        Self {
            https: setting(&HTTPS_VARS, &lookup),
            http: setting(&HTTP_VARS, &lookup),
            no_proxy,
        }
    }

    /// No proxy at all.
    #[cfg(test)]
    pub fn none() -> Self {
        Self::from_lookup(|_| None)
    }

    /// The proxies the transport may be asked to use.
    pub(crate) fn proxies(&self) -> impl Iterator<Item = &HttpProxy> {
        [&self.https, &self.http]
            .into_iter()
            .filter_map(|setting| match setting {
                Setting::Proxy(proxy) => Some(proxy),
                _ => None,
            })
    }

    /// How `url` is reached: `no_proxy` first (direct, checked), then the
    /// scheme's proxy, or the refusal of an unusable one.
    pub fn route(&self, url: &Url) -> Result<Route<'_>, ProxyProblem> {
        if self.no_proxy.matches(url.host()) {
            return Ok(Route::Direct);
        }
        let setting = match url.scheme() {
            Scheme::Https => &self.https,
            Scheme::Http => &self.http,
        };
        match setting {
            Setting::Unset => Ok(Route::Direct),
            Setting::Proxy(proxy) => Ok(Route::Via(proxy)),
            Setting::Unsupported(problem) => Err(*problem),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn env(vars: &[(&str, &str)]) -> ProxyEnv {
        let map: HashMap<String, String> = vars
            .iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect();
        ProxyEnv::from_lookup(move |name| map.get(name).cloned())
    }

    fn url(text: &str) -> Url {
        Url::parse(text).unwrap()
    }

    fn via(env: &ProxyEnv, target: &str) -> Option<(String, u16)> {
        match env.route(&url(target)).unwrap() {
            Route::Direct => None,
            Route::Via(proxy) => Some((proxy.host().to_url_form(), proxy.port())),
        }
    }

    const HTTPS: &str = "https://archlinux.org/feeds/news/";
    const HTTP: &str = "http://mirror.example.org/core.db";

    #[test]
    fn nothing_set_is_direct() {
        let env = ProxyEnv::none();
        assert_eq!(via(&env, HTTPS), None);
        assert_eq!(via(&env, HTTP), None);
        assert_eq!(env.proxies().count(), 0);
    }

    #[test]
    fn lower_case_beats_upper_case_and_all_proxy_comes_last() {
        let both = env(&[
            ("https_proxy", "http://lower.example:3128"),
            ("HTTPS_PROXY", "http://upper.example:3128"),
            ("all_proxy", "http://all.example:3128"),
        ]);
        assert_eq!(via(&both, HTTPS), Some(("lower.example".into(), 3128)));
        let upper = env(&[
            ("HTTPS_PROXY", "http://upper.example:3128"),
            ("all_proxy", "http://all.example:3128"),
        ]);
        assert_eq!(via(&upper, HTTPS), Some(("upper.example".into(), 3128)));
        let all = env(&[("ALL_PROXY", "http://all.example:8080")]);
        assert_eq!(via(&all, HTTPS), Some(("all.example".into(), 8080)));
        assert_eq!(via(&all, HTTP), Some(("all.example".into(), 8080)));
        let both_all = env(&[
            ("all_proxy", "http://lower.example:1"),
            ("ALL_PROXY", "http://upper.example:2"),
        ]);
        assert_eq!(via(&both_all, HTTPS), Some(("lower.example".into(), 1)));
    }

    #[test]
    fn upper_case_http_proxy_is_ignored() {
        let upper = env(&[("HTTP_PROXY", "http://cgi.example:3128")]);
        assert_eq!(via(&upper, HTTP), None);
        let lower = env(&[("http_proxy", "http://p.example:3128")]);
        assert_eq!(via(&lower, HTTP), Some(("p.example".into(), 3128)));
        // http_proxy is for http URLs only.
        assert_eq!(via(&lower, HTTPS), None);
    }

    #[test]
    fn an_empty_value_counts_as_unset() {
        let env = env(&[("https_proxy", "  "), ("HTTPS_PROXY", "http://p.example:1")]);
        assert_eq!(via(&env, HTTPS), Some(("p.example".into(), 1)));
    }

    #[test]
    fn bare_values_ip_literals_and_the_default_port() {
        for (value, host, port) in [
            ("proxy.example:3128", "proxy.example", 3128),
            ("proxy.example", "proxy.example", DEFAULT_PROXY_PORT),
            ("http://PROXY.Example/", "proxy.example", DEFAULT_PROXY_PORT),
            ("http://10.0.0.1:8080", "10.0.0.1", 8080),
            ("http://[fd00::1]:8080", "[fd00::1]", 8080),
            ("http://user:pw@proxy.example:3128", "proxy.example", 3128),
        ] {
            let env = env(&[("https_proxy", value)]);
            assert_eq!(
                via(&env, HTTPS),
                Some((host.to_string(), port)),
                "{value:?}"
            );
        }
    }

    #[test]
    fn socks_https_and_garbage_are_unsupported_never_direct() {
        for (value, kind) in [
            ("socks5://127.0.0.1:1080", ProxyKind::Socks),
            ("socks5h://proxy.example:1080", ProxyKind::Socks),
            ("SOCKS4://proxy.example", ProxyKind::Socks),
            ("https://proxy.example:443", ProxyKind::Https),
            ("ftp://proxy.example", ProxyKind::OtherScheme),
            ("http://proxy.example:99999", ProxyKind::Malformed),
            ("http://proxy.example/path", ProxyKind::Malformed),
            ("http://pro xy.example", ProxyKind::Malformed),
            ("http://", ProxyKind::Malformed),
            ("http://bücher.example", ProxyKind::Malformed),
        ] {
            let env = env(&[("HTTPS_PROXY", value)]);
            assert_eq!(
                env.route(&url(HTTPS)),
                Err(ProxyProblem {
                    var: ProxyVar::HttpsUpper,
                    kind
                }),
                "{value:?}"
            );
        }
    }

    #[test]
    fn no_proxy_entries() {
        let env = env(&[
            ("https_proxy", "http://p.example:3128"),
            (
                "no_proxy",
                "example.org, .corp.example, *.lan.example, 192.0.2.7, 10.0.0.0/8, [2001:db8::1], fd00::/8, bad entry",
            ),
        ]);
        for direct in [
            "https://example.org/",
            "https://www.example.org/",
            "https://corp.example/",
            "https://a.b.corp.example/",
            "https://lan.example/",
            "https://x.lan.example/",
            "https://192.0.2.7/",
            "https://10.1.2.3/",
            "https://[2001:db8::1]/",
            "https://[fd12::1]/",
        ] {
            assert_eq!(via(&env, direct), None, "{direct}");
        }
        for proxied in [
            "https://notexample.org/",
            "https://example.org.evil.example/",
            "https://192.0.2.8/",
            "https://11.0.0.1/",
            "https://[2001:db8::2]/",
            HTTPS,
        ] {
            assert!(via(&env, proxied).is_some(), "{proxied}");
        }
    }

    #[test]
    fn no_proxy_star_and_upper_case() {
        let star = env(&[("https_proxy", "http://p.example:1"), ("no_proxy", "*")]);
        assert_eq!(via(&star, HTTPS), None);
        let upper = env(&[
            ("https_proxy", "http://p.example:1"),
            ("NO_PROXY", "archlinux.org"),
        ]);
        assert_eq!(via(&upper, HTTPS), None);
        let lower_wins = env(&[
            ("https_proxy", "http://p.example:1"),
            ("no_proxy", "other.example"),
            ("NO_PROXY", "archlinux.org"),
        ]);
        assert!(via(&lower_wins, HTTPS).is_some());
    }

    #[test]
    fn no_proxy_beats_an_unusable_proxy() {
        let env = env(&[("https_proxy", "socks5://p.example"), ("no_proxy", "*")]);
        assert_eq!(env.route(&url(HTTPS)), Ok(Route::Direct));
    }

    #[test]
    fn credentials_stay_out_of_debug_and_errors() {
        let env = env(&[
            ("https_proxy", "http://alice:s3cret@p.example:3128"),
            ("http_proxy", "socks5://bob:hunter2@p.example"),
        ]);
        let shown = format!("{env:?}");
        assert!(
            !shown.contains("s3cret") && !shown.contains("alice"),
            "{shown}"
        );
        assert!(
            !shown.contains("hunter2") && !shown.contains("bob"),
            "{shown}"
        );
        let error = env.route(&url(HTTP)).unwrap_err();
        assert!(!format!("{error:?}").contains("hunter2"));
        let Route::Via(proxy) = env.route(&url(HTTPS)).unwrap() else {
            panic!("expected the proxy");
        };
        assert_eq!(
            proxy.to_transport_string(),
            "http://alice:s3cret@p.example:3128"
        );
        assert!(proxy.is_authority(&Host::Name("p.example".into()), 3128));
        assert!(!proxy.is_authority(&Host::Name("p.example".into()), 3129));
    }
}
