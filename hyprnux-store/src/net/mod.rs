//! The `Net` seam: every HTTP request the store itself makes (pacman,
//! flatpak and snapd make their own). Like `Exec`, a closed enum:
//!
//! - [`Net::Real`], from [`Net::real`] only: that panics under `cfg(test)`
//!   and is the real network in every other build, a debug one included
//!   (the latest build run from the checkout is the package's), with no
//!   flag to override;
//! - [`Net::Fixture`], test builds only: recorded single hops;
//! - [`Net::Refuse`]: nothing is sent.
//!
//! One loop ([`follow`]) runs for every seam, so the policy, the
//! redirects, the caps, the conditional GET and the hash check run in the
//! tests exactly as for real; a transport only answers one hop. The
//! module is iced-free and blocking: a fetch runs on a job thread.
//!
//! The body of a response is bounded bytes ([`Body`]), nothing more: each
//! consumer brings its own parser with its own bounds (decompressed size,
//! entries, pixels), outside this module.
//!
//! Logs never hold a URL, a query or a proxy value: errors carry fixed
//! words only, and no logger is installed for the library's own `log`
//! records (which name URIs).

pub mod address;
pub mod consent;
pub mod error;
#[cfg(test)]
pub mod fixture;
pub mod proxy;
pub mod real;
mod redirect;
pub mod request;
pub mod resolve;
pub mod status;
// The URL grammar is no network code: it lives at the crate root, where
// the deep links read it in a build without `net` too.
pub(crate) use crate::url;
pub mod validators;

use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use crate::backend::types::CancelToken;
use crate::seam::{app_real_decision, RealDecision};
use error::{FetchError, PolicyViolation, ProtocolProblem, Refusal};
use proxy::{ProxyEnv, Route};
use request::{CallKind, Request};
use resolve::AddressRule;
use status::NetStatus;
use url::{Scheme, Url};
use validators::{MediaType, Validators};

/// The size of one body read.
const CHUNK: usize = 64 * 1024;

/// Bounded bytes: no `Display`, no text conversion here. The consumer's
/// parser owns the decoding and its own bounds.
#[derive(Clone, PartialEq, Eq)]
pub struct Body(Vec<u8>);

impl Body {
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

impl fmt::Debug for Body {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Body({} bytes)", self.0.len())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Fresh(Body),
    /// The version the request named is current.
    NotModified,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response {
    pub outcome: Outcome,
    /// The final answer's; for a 304 that names none, the request's own.
    pub validators: Validators,
    pub content_type: Option<MediaType>,
    /// Redirects followed.
    pub hops: u8,
}

/// Which seam a [`Net`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetKind {
    Real,
    #[cfg(test)]
    Fixture,
    Refuse,
}

pub enum Net {
    Real(Arc<real::RealNet>),
    #[cfg(test)]
    Fixture(Arc<fixture::FixtureNet>),
    Refuse,
}

impl fmt::Debug for Net {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Net::{:?}", self.kind())
    }
}

impl Net {
    /// The real network, in every build but a test, which panics
    /// ([`app_real_decision`]).
    pub fn real(status: Arc<NetStatus>) -> Self {
        match app_real_decision(cfg!(test)) {
            RealDecision::Panic => {
                panic!("Net::real() in a test: use Net::Refuse or a FixtureNet")
            }
            RealDecision::Refuse => Self::Refuse,
            RealDecision::Real => {
                Self::Real(Arc::new(real::RealNet::new(status, ProxyEnv::from_env())))
            }
        }
    }

    pub fn kind(&self) -> NetKind {
        match self {
            Self::Real(_) => NetKind::Real,
            #[cfg(test)]
            Self::Fixture(_) => NetKind::Fixture,
            Self::Refuse => NetKind::Refuse,
        }
    }

    /// One request, redirects included. Blocking: a job thread only.
    pub fn fetch(&self, request: &Request, cancel: &CancelToken) -> Result<Response, FetchError> {
        match self {
            Self::Real(real) => run(&**real, real.status(), real.proxies(), request, cancel),
            #[cfg(test)]
            Self::Fixture(fixture) => run(
                &**fixture,
                fixture.status(),
                fixture.proxies(),
                request,
                cancel,
            ),
            Self::Refuse => Err(FetchError::Refused(Refusal::Seam)),
        }
    }
}

/// One hop, as the loop hands it to a transport.
pub(crate) struct Hop<'a> {
    pub kind: CallKind,
    pub url: &'a Url,
    pub route: Route<'a>,
    /// For a direct route: which addresses may be connected to.
    pub addresses: AddressRule,
    pub headers: &'a [(&'static str, String)],
    /// What is left of the kind's total time.
    pub remaining: Duration,
}

/// A body being read, its errors already the store's.
pub(crate) trait BodyRead {
    fn read(&mut self, buf: &mut [u8]) -> Result<usize, FetchError>;
}

/// One hop's answer: the status and the few headers the loop reads.
pub(crate) struct Answer {
    pub status: u16,
    pub location: Option<String>,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub content_type: Option<String>,
    pub content_encoding: Option<String>,
    pub content_length: Option<u64>,
    pub body: Box<dyn BodyRead>,
}

/// What answers one hop: the real client or the fixture.
pub(crate) trait Transport {
    fn hop(&self, hop: &Hop<'_>) -> Result<Answer, FetchError>;
}

/// The gates, then [`follow`], then the reachability record.
fn run(
    transport: &dyn Transport,
    status: &NetStatus,
    proxies: &ProxyEnv,
    request: &Request,
    cancel: &CancelToken,
) -> Result<Response, FetchError> {
    request.proof_holds().map_err(FetchError::Refused)?;
    status.gate()?;
    let result = follow(transport, proxies, request, cancel);
    status.record(&result);
    result
}

fn is_redirect(status: u16) -> bool {
    matches!(status, 301 | 302 | 303 | 307 | 308)
}

/// The hop loop: policy, redirects, 304, caps, hash.
fn follow(
    transport: &dyn Transport,
    proxies: &ProxyEnv,
    request: &Request,
    cancel: &CancelToken,
) -> Result<Response, FetchError> {
    let kind = request.kind();
    let limits = kind.limits();
    let deadline = Instant::now() + limits.total;
    let start = request.url();
    let headers = request.headers();
    let conditional = !request.conditional().is_empty();
    let mut url = start.clone();
    let mut hops: u8 = 0;
    loop {
        if cancel.is_cancelled() {
            return Err(FetchError::Cancelled);
        }
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .filter(|left| !left.is_zero())
            .ok_or(FetchError::TimedOut(error::Phase::Total))?;
        let addresses = kind.allows(start, &url)?;
        let route = proxies.route(&url).map_err(FetchError::ProxyUnsupported)?;
        let mut answer = transport.hop(&Hop {
            kind,
            url: &url,
            route,
            addresses,
            headers: &headers,
            remaining,
        })?;
        let content_type = answer.content_type.as_deref().and_then(MediaType::parse);
        match answer.status {
            status if is_redirect(status) => {
                if hops >= limits.max_hops {
                    return Err(PolicyViolation::TooManyRedirects.into());
                }
                let location = answer
                    .location
                    .as_deref()
                    .ok_or(PolicyViolation::BadLocation)?;
                let next = redirect::resolve(&url, location)?;
                if url.scheme() == Scheme::Https && next.scheme() == Scheme::Http {
                    return Err(PolicyViolation::Downgrade.into());
                }
                url = next;
                hops += 1;
            }
            304 => {
                if !conditional {
                    return Err(FetchError::Protocol(ProtocolProblem::UnaskedNotModified));
                }
                let mut validators = Validators::from_headers(
                    answer.etag.as_deref(),
                    answer.last_modified.as_deref(),
                );
                if validators.is_empty() {
                    validators = request.conditional().clone();
                }
                return Ok(Response {
                    outcome: Outcome::NotModified,
                    validators,
                    content_type,
                    hops,
                });
            }
            200 => {
                let body = read_body(&mut answer, limits.body_max, deadline, cancel)?;
                if let Some(digest) = request.expected_digest() {
                    if Sha256::digest(&body).as_slice() != digest.as_bytes() {
                        return Err(FetchError::HashMismatch);
                    }
                }
                return Ok(Response {
                    outcome: Outcome::Fresh(Body(body)),
                    validators: Validators::from_headers(
                        answer.etag.as_deref(),
                        answer.last_modified.as_deref(),
                    ),
                    content_type,
                    hops,
                });
            }
            status => return Err(FetchError::Status(status)),
        }
    }
}

/// The body, at most `cap` bytes: refused before reading when the
/// announced length is over, refused as soon as the bytes read pass it.
fn read_body(
    answer: &mut Answer,
    cap: u64,
    deadline: Instant,
    cancel: &CancelToken,
) -> Result<Vec<u8>, FetchError> {
    if answer
        .content_encoding
        .as_deref()
        .is_some_and(|encoding| !encoding.trim().eq_ignore_ascii_case("identity"))
    {
        return Err(FetchError::Protocol(ProtocolProblem::ContentEncoding));
    }
    if answer.content_length.is_some_and(|length| length > cap) {
        return Err(FetchError::TooLarge { cap });
    }
    let announced = answer.content_length.unwrap_or(0).min(cap);
    let mut body = Vec::with_capacity(usize::try_from(announced).unwrap_or(0));
    let mut chunk = vec![0u8; CHUNK];
    loop {
        if cancel.is_cancelled() {
            return Err(FetchError::Cancelled);
        }
        if Instant::now() >= deadline {
            return Err(FetchError::TimedOut(error::Phase::Total));
        }
        let read = answer.body.read(&mut chunk)?;
        if read == 0 {
            break;
        }
        if body.len() as u64 + read as u64 > cap {
            return Err(FetchError::TooLarge { cap });
        }
        body.extend_from_slice(&chunk[..read]);
    }
    if answer
        .content_length
        .is_some_and(|length| length != body.len() as u64)
    {
        return Err(FetchError::Protocol(ProtocolProblem::Truncated));
    }
    Ok(body)
}

#[cfg(test)]
mod tests;
