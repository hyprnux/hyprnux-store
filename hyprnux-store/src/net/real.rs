//! The real transport: the only file that names ureq and rustls. One hop
//! per call, with the library's own redirect following off, statuses not
//! turned into errors, no cookie, no compression, HTTP/1.1.
//!
//! **Agents.** One per route and address rule, built once: direct-public
//! (every name held to public addresses), direct-admin (an
//! administrator's mirror on its own host, unchecked), and one per
//! configured proxy. ureq's own proxy environment and `no_proxy` are never
//! used (`proxy(None)` or an explicit `Proxy` without a no-proxy list):
//! `proxy.rs` decides the route, so a target `no_proxy` excludes goes
//! through the direct-public agent and its check. Each agent has its own
//! connection pool, so a connection opened under one rule is never reused
//! under another.
//!
//! **The checked addresses are the connected ones.** [`CheckedResolver`]
//! wraps ureq's `DefaultResolver` (getaddrinfo) and refuses a name its
//! policy does not pass. In ureq 3.4.2, `run.rs` `connect()` resolves the
//! target through the agent's resolver and hands those addresses to the
//! connector chain; `TcpConnector` connects to exactly that list, in
//! order, and to nothing else (`unversioned/transport/tcp.rs`,
//! `try_connect_with`); `ConnectProxyConnector` resolves the proxy name
//! through the same resolver and sends the target's name in CONNECT
//! without resolving it. The chain below has no SOCKS connector and no
//! other resolution. Any bump of ureq, ureq-proto or
//! rustls-platform-verifier is its own commit, with that path read again.
//!
//! **TLS.** rustls with the ring provider, TLS 1.2 and 1.3, the platform
//! verifier (the system's trust store, which honours `SSL_CERT_FILE` /
//! `SSL_CERT_DIR` like curl). No verification is ever turned off.
//!
//! **Time.** Resolve 15 s, connect 15 s (ureq splits it across a name's
//! addresses), 60 s for the answer to start. ureq has no per-read stall
//! timeout and a per-request `timeout_global` would rebuild the TLS
//! configuration for each request, so [`StallGuard`] wraps the outer
//! transport: each wait is cut at the stall time and at the hop's
//! deadline, which `hop` sets for its thread (a fetch runs on one thread
//! from the request to the body's last byte).

use std::cell::Cell;
use std::fmt;
use std::io::{self, Read};
use std::net::IpAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ureq::config::Config;
use ureq::http::Uri;
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
use ureq::unversioned::resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::time::Duration as UreqDuration;
use ureq::unversioned::transport::{
    Buffers, ConnectProxyConnector, ConnectionDetails, Connector, NextTimeout, RustlsConnector,
    TcpConnector, Transport as UreqTransport,
};
use ureq::{Agent, BodyReader, Timeout};

use super::error::{FetchError, Phase, PolicyViolation, ProtocolProblem, TlsFailure};
use super::proxy::{HttpProxy, ProxyEnv, ProxyKind, ProxyProblem, Route};
use super::request::{CONNECT_TIMEOUT, HEADER_MAX, RESOLVE_TIMEOUT, STALL_TIMEOUT, USER_AGENT};
use super::resolve::{check_addresses, AddressRule, ResolverPolicy};
use super::status::NetStatus;
use super::url::parse_host;
use super::{Answer, BodyRead, Hop, Transport};

/// Idle connections kept per agent, and for how long.
const MAX_IDLE: usize = 4;
const MAX_IDLE_PER_HOST: usize = 2;
const IDLE_AGE: Duration = Duration::from_secs(15);

thread_local! {
    /// The running hop's deadline, for [`StallGuard`].
    static DEADLINE: Cell<Option<Instant>> = const { Cell::new(None) };
}

/// A refusal of the store's own, carried through ureq as
/// `Error::Other` and read back in [`map_error`].
#[derive(Debug)]
struct Refused(FetchError);

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0.word())
    }
}

impl std::error::Error for Refused {}

/// Which cut ended a wait.
#[derive(Debug, Clone, Copy)]
enum Cut {
    Stall,
    Deadline,
}

impl fmt::Display for Cut {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Stall => "stalled",
            Self::Deadline => "deadline",
        })
    }
}

impl std::error::Error for Cut {}

fn other(error: impl std::error::Error + Send + Sync + 'static) -> ureq::Error {
    ureq::Error::Other(Box::new(error))
}

/// The system's lookup, then the policy's decision on every address.
#[derive(Debug)]
struct CheckedResolver {
    inner: DefaultResolver,
    policy: ResolverPolicy,
}

impl Resolver for CheckedResolver {
    fn resolve(
        &self,
        uri: &Uri,
        config: &Config,
        timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        let port = uri.port_u16().or(match uri.scheme_str() {
            Some("https") => Some(443),
            Some("http") => Some(80),
            _ => None,
        });
        let (Some(host), Some(port)) = (uri.host(), port) else {
            return Err(other(Refused(PolicyViolation::BadUrl.into())));
        };
        let host = parse_host(host).map_err(|_| other(Refused(PolicyViolation::BadUrl.into())))?;
        let rule = self.policy.rule_for(&host, port);
        let addresses = match self.inner.resolve(uri, config, timeout) {
            Ok(addresses) => addresses,
            // getaddrinfo's own failure.
            Err(ureq::Error::Io(_)) => return Err(ureq::Error::HostNotFound),
            Err(error) => return Err(error),
        };
        if let Some(rule) = rule {
            let ips: Vec<IpAddr> = addresses.iter().map(|address| address.ip()).collect();
            check_addresses(rule, &ips).map_err(|refusal| other(Refused(refusal)))?;
        }
        Ok(addresses)
    }
}

/// The last connector of the chain: wraps the outer transport in
/// [`Guarded`].
#[derive(Debug)]
struct StallGuard;

impl<In: UreqTransport> Connector<In> for StallGuard {
    type Out = Guarded;

    fn connect(
        &self,
        _: &ConnectionDetails,
        chained: Option<In>,
    ) -> Result<Option<Self::Out>, ureq::Error> {
        Ok(chained.map(|transport| Guarded(transport.boxed())))
    }
}

#[derive(Debug)]
struct Guarded(Box<dyn UreqTransport>);

/// `timeout` cut at the stall time and the deadline, with which cut
/// binds (`None`: ureq's own).
fn bound(timeout: NextTimeout) -> Result<(NextTimeout, Option<Cut>), ureq::Error> {
    let mut after = *timeout.after;
    let mut cut = None;
    if STALL_TIMEOUT < after {
        after = STALL_TIMEOUT;
        cut = Some(Cut::Stall);
    }
    if let Some(deadline) = DEADLINE.with(Cell::get) {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(other(Cut::Deadline));
        }
        if left < after {
            after = left;
            cut = Some(Cut::Deadline);
        }
    }
    Ok((
        NextTimeout {
            after: UreqDuration::Exact(after),
            reason: timeout.reason,
        },
        cut,
    ))
}

fn cut_result<T>(result: Result<T, ureq::Error>, cut: Option<Cut>) -> Result<T, ureq::Error> {
    match (result, cut) {
        (Err(ureq::Error::Timeout(_)), Some(cut)) => Err(other(cut)),
        (result, _) => result,
    }
}

impl UreqTransport for Guarded {
    fn buffers(&mut self) -> &mut dyn Buffers {
        self.0.buffers()
    }

    fn transmit_output(&mut self, amount: usize, timeout: NextTimeout) -> Result<(), ureq::Error> {
        let (timeout, cut) = bound(timeout)?;
        cut_result(self.0.transmit_output(amount, timeout), cut)
    }

    fn await_input(&mut self, timeout: NextTimeout) -> Result<bool, ureq::Error> {
        let (timeout, cut) = bound(timeout)?;
        cut_result(self.0.await_input(timeout), cut)
    }

    fn is_open(&mut self) -> bool {
        self.0.is_open()
    }

    fn is_tls(&self) -> bool {
        self.0.is_tls()
    }
}

fn tls_config() -> TlsConfig {
    TlsConfig::builder()
        .provider(TlsProvider::Rustls)
        .root_certs(RootCerts::PlatformVerifier)
        .unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .build()
}

fn agent(proxy: Option<ureq::Proxy>, policy: ResolverPolicy) -> Agent {
    let config = Agent::config_builder()
        .proxy(proxy)
        .http_status_as_error(false)
        .max_redirects(0)
        .save_redirect_history(false)
        .user_agent(USER_AGENT)
        .accept_encoding("identity")
        .max_response_header_size(HEADER_MAX)
        .max_idle_connections(MAX_IDLE)
        .max_idle_connections_per_host(MAX_IDLE_PER_HOST)
        .max_idle_age(IDLE_AGE)
        .timeout_resolve(Some(RESOLVE_TIMEOUT))
        .timeout_connect(Some(CONNECT_TIMEOUT))
        .timeout_recv_response(Some(STALL_TIMEOUT))
        .tls_config(tls_config())
        .build();
    // No SOCKS connector, no other resolution: see the module docs.
    let connector =
        ().chain(ConnectProxyConnector::default())
            .chain(TcpConnector::default())
            .chain(RustlsConnector::default())
            .chain(StallGuard);
    Agent::with_parts(
        config,
        connector,
        CheckedResolver {
            inner: DefaultResolver::default(),
            policy,
        },
    )
}

/// The real network. Built by `Net::real` only, in every build but a test.
pub struct RealNet {
    status: Arc<NetStatus>,
    proxies: ProxyEnv,
    direct_public: Agent,
    direct_admin: Agent,
    /// One agent per configured proxy; `None` when ureq refused the value.
    proxied: Vec<(HttpProxy, Option<Agent>)>,
}

impl fmt::Debug for RealNet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RealNet")
            .field("proxies", &self.proxies)
            .finish_non_exhaustive()
    }
}

impl RealNet {
    pub(crate) fn new(status: Arc<NetStatus>, proxies: ProxyEnv) -> Self {
        let proxied = proxies
            .proxies()
            .map(|proxy| {
                let agent = ureq::Proxy::new(&proxy.to_transport_string())
                    .ok()
                    .map(|ureq_proxy| {
                        agent(Some(ureq_proxy), ResolverPolicy::Proxied(proxy.clone()))
                    });
                (proxy.clone(), agent)
            })
            .collect();
        Self {
            status,
            direct_public: agent(None, ResolverPolicy::Direct(AddressRule::PublicOnly)),
            direct_admin: agent(None, ResolverPolicy::Direct(AddressRule::AdminTrusted)),
            proxied,
            proxies,
        }
    }

    pub(crate) fn status(&self) -> &NetStatus {
        &self.status
    }

    pub(crate) fn proxies(&self) -> &ProxyEnv {
        &self.proxies
    }

    fn agent_for(&self, hop: &Hop<'_>) -> Result<&Agent, FetchError> {
        match hop.route {
            Route::Direct => Ok(match hop.addresses {
                AddressRule::PublicOnly => &self.direct_public,
                AddressRule::AdminTrusted => &self.direct_admin,
            }),
            Route::Via(proxy) => self
                .proxied
                .iter()
                .find(|(known, _)| known == proxy)
                .and_then(|(_, agent)| agent.as_ref())
                .ok_or(FetchError::ProxyUnsupported(ProxyProblem {
                    var: proxy.var(),
                    kind: ProxyKind::Malformed,
                })),
        }
    }
}

struct RealBody {
    reader: BodyReader<'static>,
    deadline: Instant,
}

impl BodyRead for RealBody {
    fn read(&mut self, buf: &mut [u8]) -> Result<usize, FetchError> {
        DEADLINE.with(|cell| cell.set(Some(self.deadline)));
        self.reader
            .read(buf)
            .map_err(|error| map_error(ureq::Error::from(error)))
    }
}

impl Transport for RealNet {
    fn hop(&self, hop: &Hop<'_>) -> Result<Answer, FetchError> {
        let agent = self.agent_for(hop)?;
        let deadline = Instant::now() + hop.remaining;
        DEADLINE.with(|cell| cell.set(Some(deadline)));
        let mut request = agent.get(hop.url.to_request_string());
        for (name, value) in hop.headers {
            request = request.header(*name, value.as_str());
        }
        let response = request.call().map_err(map_error)?;
        let (parts, body) = response.into_parts();
        let header = |name: &str| {
            parts
                .headers
                .get(name)
                .and_then(|value| value.to_str().ok())
                .map(str::to_string)
        };
        let content_length = body.content_length();
        let reader = body
            .into_with_config()
            .limit(hop.kind.limits().body_max.saturating_add(1))
            .reader();
        Ok(Answer {
            status: parts.status.as_u16(),
            location: header("location"),
            etag: header("etag"),
            last_modified: header("last-modified"),
            content_type: header("content-type"),
            content_encoding: header("content-encoding"),
            content_length,
            body: Box::new(RealBody { reader, deadline }),
        })
    }
}

fn tls_failure(error: &rustls::Error) -> TlsFailure {
    use rustls::CertificateError as Cert;
    match error {
        rustls::Error::InvalidCertificate(why) => match why {
            Cert::UnknownIssuer => TlsFailure::UnknownIssuer,
            Cert::NotValidForName | Cert::NotValidForNameContext { .. } => TlsFailure::NameMismatch,
            Cert::Expired
            | Cert::ExpiredContext { .. }
            | Cert::NotValidYet
            | Cert::NotValidYetContext { .. } => TlsFailure::Expired,
            Cert::Revoked => TlsFailure::Revoked,
            _ => TlsFailure::Other,
        },
        _ => TlsFailure::Other,
    }
}

fn map_io(error: &io::Error) -> FetchError {
    if let Some(tls) = error
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<rustls::Error>())
    {
        return FetchError::Tls(tls_failure(tls));
    }
    match error.kind() {
        io::ErrorKind::ConnectionRefused
        | io::ErrorKind::HostUnreachable
        | io::ErrorKind::NetworkUnreachable
        | io::ErrorKind::NetworkDown
        | io::ErrorKind::AddrNotAvailable => FetchError::Connect,
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => FetchError::Stalled,
        io::ErrorKind::UnexpectedEof => FetchError::Protocol(ProtocolProblem::Truncated),
        kind => FetchError::Io(kind),
    }
}

/// ureq's error in the store's words; nothing of its text is kept.
fn map_error(error: ureq::Error) -> FetchError {
    match error {
        ureq::Error::Other(inner) => {
            if let Some(Refused(refusal)) = inner.downcast_ref::<Refused>() {
                refusal.clone()
            } else if let Some(cut) = inner.downcast_ref::<Cut>() {
                match cut {
                    Cut::Stall => FetchError::Stalled,
                    Cut::Deadline => FetchError::TimedOut(Phase::Total),
                }
            } else {
                FetchError::Protocol(ProtocolProblem::Malformed)
            }
        }
        ureq::Error::HostNotFound => FetchError::Dns,
        ureq::Error::Timeout(timeout) => match timeout {
            Timeout::Global | Timeout::PerCall => FetchError::TimedOut(Phase::Total),
            Timeout::Resolve => FetchError::TimedOut(Phase::Resolve),
            Timeout::Connect => FetchError::TimedOut(Phase::Connect),
            _ => FetchError::Stalled,
        },
        ureq::Error::Io(error) => map_io(&error),
        ureq::Error::Rustls(error) => FetchError::Tls(tls_failure(&error)),
        ureq::Error::Tls(_) => FetchError::Tls(TlsFailure::Other),
        ureq::Error::LargeResponseHeader(..) => {
            FetchError::Protocol(ProtocolProblem::HeadersTooLarge)
        }
        ureq::Error::ConnectProxyFailed(_) => FetchError::Protocol(ProtocolProblem::ProxyRefused),
        // The reader's limit is the cap plus one.
        ureq::Error::BodyExceedsLimit(limit) => FetchError::TooLarge {
            cap: limit.saturating_sub(1),
        },
        ureq::Error::TlsRequired => FetchError::Policy(PolicyViolation::Scheme),
        ureq::Error::BadUri(_) | ureq::Error::InvalidProxyUrl => {
            FetchError::Policy(PolicyViolation::BadUrl)
        }
        ureq::Error::ConnectionFailed => FetchError::Connect,
        _ => FetchError::Protocol(ProtocolProblem::Malformed),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::address::AddressClass;

    fn refused_class(error: &FetchError) -> Option<AddressClass> {
        match error {
            FetchError::Policy(PolicyViolation::NonPublicAddress(class)) => Some(*class),
            _ => None,
        }
    }

    fn uri(text: &str) -> Uri {
        text.parse().unwrap()
    }

    fn resolver(policy: ResolverPolicy) -> CheckedResolver {
        CheckedResolver {
            inner: DefaultResolver::default(),
            policy,
        }
    }

    fn resolve(resolver: &CheckedResolver, text: &str) -> Result<Vec<IpAddr>, FetchError> {
        let config = Agent::config_builder().proxy(None).build();
        resolver
            .resolve(
                &uri(text),
                &config,
                NextTimeout {
                    after: UreqDuration::Exact(Duration::from_secs(5)),
                    reason: Timeout::Resolve,
                },
            )
            .map(|addresses| addresses.iter().map(|address| address.ip()).collect())
            .map_err(map_error)
    }

    // IP literals only: getaddrinfo answers them without any lookup, so
    // these tests touch no network and no resolver.
    #[test]
    fn the_checked_resolver_refuses_a_private_literal() {
        let public = resolver(ResolverPolicy::Direct(AddressRule::PublicOnly));
        let refused = resolve(&public, "https://10.0.0.7/").unwrap_err();
        assert_eq!(refused_class(&refused), Some(AddressClass::Private));
        let refused = resolve(&public, "https://[::1]/").unwrap_err();
        assert_eq!(refused_class(&refused), Some(AddressClass::Loopback));
        assert_eq!(
            resolve(&public, "https://95.217.163.246/").unwrap(),
            vec!["95.217.163.246".parse::<IpAddr>().unwrap()]
        );
        let admin = resolver(ResolverPolicy::Direct(AddressRule::AdminTrusted));
        assert!(resolve(&admin, "http://192.168.1.10:8080/").is_ok());
    }

    #[test]
    fn the_checked_resolver_skips_the_proxy_authority_only() {
        let env = ProxyEnv::from_lookup(|name| {
            (name == "https_proxy").then(|| "http://127.0.0.1:3128".to_string())
        });
        let proxy = env.proxies().next().unwrap().clone();
        let proxied = resolver(ResolverPolicy::Proxied(proxy));
        assert!(resolve(&proxied, "http://127.0.0.1:3128").is_ok());
        let refused = resolve(&proxied, "http://127.0.0.1:3129").unwrap_err();
        assert_eq!(refused_class(&refused), Some(AddressClass::Loopback));
    }

    #[test]
    fn the_deadline_and_the_stall_cut_a_wait() {
        let long = NextTimeout {
            after: UreqDuration::NotHappening,
            reason: Timeout::RecvBody,
        };
        DEADLINE.with(|cell| cell.set(None));
        let (timeout, cut) = bound(long).unwrap();
        assert_eq!(*timeout.after, STALL_TIMEOUT);
        assert!(matches!(cut, Some(Cut::Stall)));
        DEADLINE.with(|cell| cell.set(Some(Instant::now() + Duration::from_secs(5))));
        let (timeout, cut) = bound(long).unwrap();
        assert!(*timeout.after <= Duration::from_secs(5));
        assert!(matches!(cut, Some(Cut::Deadline)));
        let short = NextTimeout {
            after: UreqDuration::Exact(Duration::from_secs(1)),
            reason: Timeout::Connect,
        };
        let (_, cut) = bound(short).unwrap();
        assert!(cut.is_none());
        DEADLINE.with(|cell| cell.set(Some(Instant::now())));
        assert_eq!(
            map_error(bound(long).unwrap_err()),
            FetchError::TimedOut(Phase::Total)
        );
        DEADLINE.with(|cell| cell.set(None));
        assert_eq!(
            map_error(
                cut_result::<()>(
                    Err(ureq::Error::Timeout(Timeout::RecvBody)),
                    Some(Cut::Stall)
                )
                .unwrap_err()
            ),
            FetchError::Stalled
        );
    }

    #[test]
    fn ureq_errors_keep_no_text() {
        assert_eq!(map_error(ureq::Error::HostNotFound), FetchError::Dns);
        assert_eq!(
            map_error(ureq::Error::Timeout(Timeout::Global)),
            FetchError::TimedOut(Phase::Total)
        );
        assert_eq!(
            map_error(ureq::Error::Timeout(Timeout::Connect)),
            FetchError::TimedOut(Phase::Connect)
        );
        assert_eq!(
            map_error(ureq::Error::Timeout(Timeout::RecvResponse)),
            FetchError::Stalled
        );
        assert_eq!(
            map_error(ureq::Error::ConnectProxyFailed("secret proxy text".into())),
            FetchError::Protocol(ProtocolProblem::ProxyRefused)
        );
        assert_eq!(
            map_error(ureq::Error::Io(io::ErrorKind::ConnectionRefused.into())),
            FetchError::Connect
        );
        let tls = io::Error::new(
            io::ErrorKind::InvalidData,
            rustls::Error::InvalidCertificate(rustls::CertificateError::UnknownIssuer),
        );
        assert_eq!(
            map_error(ureq::Error::Io(tls)),
            FetchError::Tls(TlsFailure::UnknownIssuer)
        );
        assert_eq!(
            map_error(ureq::Error::Rustls(rustls::Error::InvalidCertificate(
                rustls::CertificateError::NotValidForName
            ))),
            FetchError::Tls(TlsFailure::NameMismatch)
        );
    }
}
