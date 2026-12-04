//! `FixtureNet`: recorded single hops, beneath the shared loop of
//! `net/mod.rs`, so the policy, the redirects, the caps, the conditional
//! GET, consent and the address check run in tests exactly as for real.
//! Test builds only; `scripts/check-release-no-sim.sh` refuses
//! a release binary that holds its marker.
//!
//! A hop matches an exchange on its kind, its URL and the conditional
//! headers sent, exactly. An unmatched hop is
//! [`Refusal::NoFixture`], never the network. A direct hop resolves its
//! host from the fixture's `resolve` table (an undeclared name is refused
//! the same way) and the kind's address rule applies; a hop through a
//! proxy resolves nothing, like the real CONNECT. The header cap applies
//! here too, and the body caps are the loop's.
//!
//! The format, `tests/fixtures/net/<case>/exchanges.json`:
//!
//! ```json
//! { "provenance": "hand-made: …",
//!   "resolve": { "archlinux.org": ["95.217.163.246"] },
//!   "env": { "https_proxy": "http://proxy.example:3128" },
//!   "exchanges": [
//!     { "request": { "kind": "arch-news", "url": "https://archlinux.org/feeds/news/",
//!                    "if_none_match": null, "if_modified_since": null },
//!       "response": { "status": 200, "headers": { "etag": "\"1\"" }, "body": "news.xml" },
//!       "then": null },
//!     { "request": { "kind": "mirror-db", "url": "https://mirror.example.org/core.db" },
//!       "error": "connect" } ] }
//! ```
//!
//! `body` names a file next to the JSON (`body_text` gives it inline);
//! `then` is a failure after the body's bytes (`stall`, `io`…). Errors:
//! `dns | connect | tls-unknown-issuer | tls-name-mismatch | tls-expired |
//! timeout | stall | io`.

use std::collections::{BTreeMap, HashMap};
use std::io::{self, Read};
use std::net::IpAddr;
use std::path::Path;
use std::sync::{Arc, Mutex};

use serde::Deserialize;

use super::error::{FetchError, Phase, ProtocolProblem, Refusal, TlsFailure};
use super::proxy::{ProxyEnv, Route};
use super::request::{CallKind, HEADER_MAX};
use super::resolve::check_addresses;
use super::status::NetStatus;
use super::url::Host;
use super::{Answer, BodyRead, Hop, Transport};

/// The largest body file a fixture loads (over every kind's cap, so the
/// caps can be tested).
const BODY_FILE_MAX: u64 = 64 * 1024 * 1024 + 1;
/// The largest `exchanges.json`.
const JSON_MAX: u64 = 1024 * 1024;

/// A failure a fixture answers with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FixtureFailure {
    Dns,
    Connect,
    TlsUnknownIssuer,
    TlsNameMismatch,
    TlsExpired,
    Timeout,
    Stall,
    Io,
}

impl FixtureFailure {
    fn from_word(word: &str) -> Option<Self> {
        Some(match word {
            "dns" => Self::Dns,
            "connect" => Self::Connect,
            "tls-unknown-issuer" => Self::TlsUnknownIssuer,
            "tls-name-mismatch" => Self::TlsNameMismatch,
            "tls-expired" => Self::TlsExpired,
            "timeout" => Self::Timeout,
            "stall" => Self::Stall,
            "io" => Self::Io,
            _ => return None,
        })
    }

    fn error(self) -> FetchError {
        match self {
            Self::Dns => FetchError::Dns,
            Self::Connect => FetchError::Connect,
            Self::TlsUnknownIssuer => FetchError::Tls(TlsFailure::UnknownIssuer),
            Self::TlsNameMismatch => FetchError::Tls(TlsFailure::NameMismatch),
            Self::TlsExpired => FetchError::Tls(TlsFailure::Expired),
            Self::Timeout => FetchError::TimedOut(Phase::Connect),
            Self::Stall => FetchError::Stalled,
            Self::Io => FetchError::Io(io::ErrorKind::ConnectionReset),
        }
    }
}

/// An answer: status, headers, body, and an optional failure after it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub then: Option<FixtureFailure>,
}

impl Reply {
    /// 200 with `body` and its `Content-Length`.
    pub fn ok(body: &[u8]) -> Self {
        Self::status(200)
            .header("content-length", &body.len().to_string())
            .body(body)
    }

    pub fn status(status: u16) -> Self {
        Self {
            status,
            headers: Vec::new(),
            body: Vec::new(),
            then: None,
        }
    }

    pub fn redirect(status: u16, location: &str) -> Self {
        Self::status(status).header("location", location)
    }

    pub fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_string(), value.to_string()));
        self
    }

    pub fn body(mut self, body: &[u8]) -> Self {
        self.body = body.to_vec();
        self
    }

    pub fn then(mut self, failure: FixtureFailure) -> Self {
        self.then = Some(failure);
        self
    }

    fn get(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

#[derive(Debug, Clone)]
enum Answered {
    Reply(Reply),
    Fail(FixtureFailure),
}

#[derive(Debug, Clone)]
struct Exchange {
    kind: CallKind,
    url: String,
    if_none_match: Option<String>,
    if_modified_since: Option<String>,
    answer: Answered,
}

/// One hop the fixture was asked for, for the tests' assertions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeenHop {
    pub kind: CallKind,
    pub url: String,
    pub via_proxy: bool,
    pub headers: Vec<(&'static str, String)>,
}

#[derive(Debug)]
pub struct FixtureNet {
    status: Arc<NetStatus>,
    proxies: ProxyEnv,
    resolve: HashMap<String, Vec<IpAddr>>,
    exchanges: Vec<Exchange>,
    seen: Mutex<Vec<SeenHop>>,
}

impl Default for FixtureNet {
    fn default() -> Self {
        Self::new()
    }
}

impl FixtureNet {
    /// No exchange, no proxy, the network state unknown.
    pub fn new() -> Self {
        Self {
            status: Arc::new(NetStatus::new()),
            proxies: ProxyEnv::none(),
            resolve: HashMap::new(),
            exchanges: Vec::new(),
            seen: Mutex::new(Vec::new()),
        }
    }

    pub fn with_status(mut self, status: Arc<NetStatus>) -> Self {
        self.status = status;
        self
    }

    pub fn with_proxies(mut self, proxies: ProxyEnv) -> Self {
        self.proxies = proxies;
        self
    }

    /// What `host` resolves to on a direct hop.
    pub fn resolve(mut self, host: &str, addresses: &[&str]) -> Self {
        let addresses = addresses
            .iter()
            .map(|text| text.parse().expect("a fixture address"))
            .collect();
        self.resolve.insert(host.to_string(), addresses);
        self
    }

    /// `reply` to an unconditional `kind` hop to `url`.
    pub fn reply(self, kind: CallKind, url: &str, reply: Reply) -> Self {
        self.reply_when(kind, url, None, None, reply)
    }

    /// `reply` to a hop that sent exactly these conditional headers.
    pub fn reply_when(
        mut self,
        kind: CallKind,
        url: &str,
        if_none_match: Option<&str>,
        if_modified_since: Option<&str>,
        reply: Reply,
    ) -> Self {
        self.exchanges.push(Exchange {
            kind,
            url: url.to_string(),
            if_none_match: if_none_match.map(str::to_string),
            if_modified_since: if_modified_since.map(str::to_string),
            answer: Answered::Reply(reply),
        });
        self
    }

    pub fn fail(mut self, kind: CallKind, url: &str, failure: FixtureFailure) -> Self {
        self.exchanges.push(Exchange {
            kind,
            url: url.to_string(),
            if_none_match: None,
            if_modified_since: None,
            answer: Answered::Fail(failure),
        });
        self
    }

    pub fn status(&self) -> &NetStatus {
        &self.status
    }

    pub fn proxies(&self) -> &ProxyEnv {
        &self.proxies
    }

    /// The hops asked for, in order.
    pub fn seen(&self) -> Vec<SeenHop> {
        self.seen.lock().expect("the fixture log").clone()
    }

    pub fn calls(&self) -> usize {
        self.seen.lock().expect("the fixture log").len()
    }

    /// `<dir>/exchanges.json` and the body files next to it.
    pub fn load(dir: &Path) -> Result<Self, String> {
        let text = read_capped(&dir.join("exchanges.json"), JSON_MAX)?;
        let file: FixtureFile =
            serde_json::from_slice(&text).map_err(|why| format!("exchanges.json: {why}"))?;
        if file.provenance.trim().is_empty() {
            return Err("exchanges.json: no provenance".into());
        }
        let mut net =
            Self::new().with_proxies(ProxyEnv::from_lookup(|name| file.env.get(name).cloned()));
        for (host, addresses) in &file.resolve {
            let addresses = addresses
                .iter()
                .map(|text| text.parse().map_err(|_| format!("resolve {host}: {text}")))
                .collect::<Result<Vec<IpAddr>, String>>()?;
            net.resolve.insert(host.clone(), addresses);
        }
        for (index, exchange) in file.exchanges.into_iter().enumerate() {
            let kind = CallKind::from_word(&exchange.request.kind)
                .ok_or(format!("exchange {index}: kind {}", exchange.request.kind))?;
            let answer = match (exchange.response, exchange.error) {
                (Some(response), None) => {
                    let body = match (response.body, response.body_text) {
                        (Some(name), None) => {
                            if name.contains('/') || name.starts_with('.') {
                                return Err(format!("exchange {index}: body {name}"));
                            }
                            read_capped(&dir.join(&name), BODY_FILE_MAX)?
                        }
                        (None, Some(text)) => text.into_bytes(),
                        (None, None) => Vec::new(),
                        (Some(_), Some(_)) => {
                            return Err(format!("exchange {index}: body and body_text"))
                        }
                    };
                    let then = match exchange.then {
                        Some(word) => Some(
                            FixtureFailure::from_word(&word)
                                .ok_or(format!("exchange {index}: then {word}"))?,
                        ),
                        None => None,
                    };
                    Answered::Reply(Reply {
                        status: response.status,
                        headers: response.headers.into_iter().collect(),
                        body,
                        then,
                    })
                }
                (None, Some(word)) => Answered::Fail(
                    FixtureFailure::from_word(&word)
                        .ok_or(format!("exchange {index}: error {word}"))?,
                ),
                _ => return Err(format!("exchange {index}: one of response or error")),
            };
            net.exchanges.push(Exchange {
                kind,
                url: exchange.request.url,
                if_none_match: exchange.request.if_none_match,
                if_modified_since: exchange.request.if_modified_since,
                answer,
            });
        }
        Ok(net)
    }
}

fn read_capped(path: &Path, cap: u64) -> Result<Vec<u8>, String> {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let file = std::fs::File::open(path).map_err(|why| format!("{name}: {why}"))?;
    let mut bytes = Vec::new();
    file.take(cap + 1)
        .read_to_end(&mut bytes)
        .map_err(|why| format!("{name}: {why}"))?;
    if bytes.len() as u64 > cap {
        return Err(format!("{name}: over {cap} bytes"));
    }
    Ok(bytes)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FixtureFile {
    provenance: String,
    #[serde(default)]
    resolve: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    exchanges: Vec<FileExchange>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FileExchange {
    request: FileRequest,
    #[serde(default)]
    response: Option<FileResponse>,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    then: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FileRequest {
    kind: String,
    url: String,
    #[serde(default)]
    if_none_match: Option<String>,
    #[serde(default)]
    if_modified_since: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FileResponse {
    status: u16,
    #[serde(default)]
    headers: BTreeMap<String, String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    body_text: Option<String>,
}

struct FixtureBody {
    bytes: Vec<u8>,
    at: usize,
    then: Option<FixtureFailure>,
}

impl BodyRead for FixtureBody {
    fn read(&mut self, buf: &mut [u8]) -> Result<usize, FetchError> {
        if self.at < self.bytes.len() {
            let count = buf.len().min(self.bytes.len() - self.at);
            buf[..count].copy_from_slice(&self.bytes[self.at..self.at + count]);
            self.at += count;
            return Ok(count);
        }
        match self.then.take() {
            Some(failure) => Err(failure.error()),
            None => Ok(0),
        }
    }
}

fn no_fixture(kind: CallKind) -> FetchError {
    // The kind only: a log never names a URL.
    eprintln!(
        "hyprnux-store: no network fixture for a {} hop",
        kind.word()
    );
    FetchError::Refused(Refusal::NoFixture(kind))
}

impl Transport for FixtureNet {
    fn hop(&self, hop: &Hop<'_>) -> Result<Answer, FetchError> {
        let url = hop.url.to_request_string();
        let sent = |name: &str| {
            hop.headers
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| value.clone())
        };
        self.seen.lock().expect("the fixture log").push(SeenHop {
            kind: hop.kind,
            url: url.clone(),
            via_proxy: matches!(hop.route, Route::Via(_)),
            headers: hop.headers.to_vec(),
        });
        if hop.route == Route::Direct {
            let addresses = match hop.url.host() {
                Host::Name(name) => match self.resolve.get(name) {
                    Some(addresses) => addresses.clone(),
                    None => return Err(no_fixture(hop.kind)),
                },
                Host::V4(v4) => vec![IpAddr::V4(*v4)],
                Host::V6(v6) => vec![IpAddr::V6(*v6)],
            };
            check_addresses(hop.addresses, &addresses)?;
        }
        let (if_none_match, if_modified_since) = (sent("If-None-Match"), sent("If-Modified-Since"));
        let Some(exchange) = self.exchanges.iter().find(|exchange| {
            exchange.kind == hop.kind
                && exchange.url == url
                && exchange.if_none_match == if_none_match
                && exchange.if_modified_since == if_modified_since
        }) else {
            return Err(no_fixture(hop.kind));
        };
        let reply = match &exchange.answer {
            Answered::Fail(failure) => return Err(failure.error()),
            Answered::Reply(reply) => reply,
        };
        let header_bytes: usize = reply
            .headers
            .iter()
            .map(|(name, value)| name.len() + value.len() + 4)
            .sum();
        if header_bytes > HEADER_MAX {
            return Err(FetchError::Protocol(ProtocolProblem::HeadersTooLarge));
        }
        let content_length = match reply.get("content-length") {
            Some(text) => Some(
                text.trim()
                    .parse::<u64>()
                    .map_err(|_| FetchError::Protocol(ProtocolProblem::Malformed))?,
            ),
            None => None,
        };
        Ok(Answer {
            status: reply.status,
            location: reply.get("location").map(str::to_string),
            etag: reply.get("etag").map(str::to_string),
            last_modified: reply.get("last-modified").map(str::to_string),
            content_type: reply.get("content-type").map(str::to_string),
            content_encoding: reply.get("content-encoding").map(str::to_string),
            content_length,
            body: Box::new(FixtureBody {
                bytes: reply.body.clone(),
                at: 0,
                then: reply.then,
            }),
        })
    }
}
