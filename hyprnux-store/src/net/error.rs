//! Why a fetch did not give a body. No variant carries a URL, a query, a
//! proxy value or credential, or a resolved address: only fixed words, the
//! class of a refused address, an HTTP status and an I/O kind. The texts
//! come from the catalog: [`FetchError::basic_text`] for everyone,
//! [`FetchError::detail_text`] for Advanced and Details.

use std::io;

use super::address::AddressClass;
use super::proxy::ProxyProblem;
#[cfg(test)]
use super::request::CallKind;
use crate::i18n::{keys, I18n};

/// Why nothing was sent, by the store's own choice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// The refusing seam (tests).
    Seam,
    /// A fixture seam with no answer for this hop.
    #[cfg(test)]
    NoFixture(CallKind),
    /// Pictures from the internet are off now (the proof is rechecked when
    /// the request runs).
    Consent,
    /// The AUR is off now.
    SourceOff,
}

/// A rule of the network policy the request or an answer broke.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PolicyViolation {
    /// Not https where https is required, or not http(s) at all.
    Scheme,
    /// A port the kind does not take.
    Port,
    /// An IP address instead of a name.
    IpLiteral,
    /// A local name for a public kind, or a redirect to a host the kind
    /// does not reach.
    HostNotAllowed,
    /// The name resolved to an address of this class.
    NonPublicAddress(AddressClass),
    TooManyRedirects,
    /// A redirect from https to http.
    Downgrade,
    /// A redirect with no, or no readable, `Location`.
    BadLocation,
    /// A URL the transport could not take.
    BadUrl,
}

/// What the certificate check said, in the words a person can act on
/// (a company network that inspects secure connections shows as
/// [`TlsFailure::UnknownIssuer`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TlsFailure {
    UnknownIssuer,
    NameMismatch,
    /// Expired or not valid yet: the certificate or the clock is wrong.
    Expired,
    Revoked,
    Other,
}

/// Which deadline passed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Resolve,
    Connect,
    /// The kind's total time, across every hop and the body.
    Total,
}

/// An answer the store does not read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProtocolProblem {
    /// "Not modified" to a request that named no version.
    UnaskedNotModified,
    /// A compressed answer to a request that asked for none.
    ContentEncoding,
    /// Headers over the cap.
    HeadersTooLarge,
    /// The body ended before its announced length.
    Truncated,
    /// The proxy refused to open the connection.
    ProxyRefused,
    /// Anything else the HTTP reader refused.
    Malformed,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FetchError {
    #[error("not fetched: {0:?}")]
    Refused(Refusal),
    #[error("refused by the network policy: {0:?}")]
    Policy(PolicyViolation),
    #[error("offline")]
    Offline,
    #[error("captive portal")]
    CaptivePortal,
    /// A proxy setting the store cannot use. Never a direct attempt
    /// instead.
    #[error("unsupported proxy: {0:?}")]
    ProxyUnsupported(ProxyProblem),
    #[error("name not found")]
    Dns,
    #[error("could not connect")]
    Connect,
    #[error("certificate: {0:?}")]
    Tls(TlsFailure),
    #[error("timed out ({0:?})")]
    TimedOut(Phase),
    /// No byte for the stall time.
    #[error("stalled")]
    Stalled,
    #[error("larger than {cap} bytes")]
    TooLarge { cap: u64 },
    #[error("HTTP {0}")]
    Status(u16),
    #[error("malformed answer: {0:?}")]
    Protocol(ProtocolProblem),
    #[error("content hash mismatch")]
    HashMismatch,
    #[error("cancelled")]
    Cancelled,
    #[error("I/O: {0:?}")]
    Io(io::ErrorKind),
}

impl FetchError {
    /// A failure that says the server could not be reached at all: shown
    /// as "isn't answering" until the next success or network change. It
    /// never stops a later request (only NetworkManager's state does).
    pub fn is_unreachable(&self) -> bool {
        matches!(
            self,
            Self::Dns | Self::Connect | Self::TimedOut(_) | Self::Stalled
        )
    }

    /// For a mirror: whether the next `Server` is worth a try. Not when
    /// the machine is offline, the proxy is unusable, the user stopped it
    /// or the store refused it itself: every server would end the same.
    pub fn tries_next_server(&self) -> bool {
        !matches!(
            self,
            Self::Refused(_)
                | Self::Offline
                | Self::CaptivePortal
                | Self::ProxyUnsupported(_)
                | Self::Cancelled
        )
    }

    /// The Basic sentence, or `None` for a cancel (the job already says it
    /// stopped).
    // Kept for its specified caller (architecture §5): the offline and error texts.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn basic_text(&self, i18n: &I18n) -> Option<String> {
        let key = match self {
            Self::Cancelled => return None,
            Self::Offline => keys::NET_OFFLINE,
            Self::CaptivePortal => keys::NET_CAPTIVE_PORTAL,
            Self::ProxyUnsupported(_) => keys::NET_PROXY_UNSUPPORTED,
            _ => keys::NET_UNREACHABLE,
        };
        Some(i18n.t(key))
    }

    /// The Advanced and Details sentence: the exact cause.
    // Kept for its specified caller (architecture §5): the offline and error texts.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn detail_text(&self, i18n: &I18n) -> String {
        match self {
            Self::Refused(why) => match why {
                Refusal::Seam => i18n.t(keys::NET_ADVANCED_REFUSED_SEAM),
                #[cfg(test)]
                Refusal::NoFixture(kind) => i18n.t_with(
                    keys::NET_ADVANCED_REFUSED_NO_FIXTURE,
                    &[("kind", kind.word())],
                ),
                Refusal::Consent => i18n.t(keys::NET_ADVANCED_REFUSED_CONSENT),
                Refusal::SourceOff => i18n.t(keys::NET_ADVANCED_REFUSED_SOURCE_OFF),
            },
            Self::Policy(why) => match why {
                PolicyViolation::Scheme => i18n.t(keys::NET_ADVANCED_POLICY_SCHEME),
                PolicyViolation::Port => i18n.t(keys::NET_ADVANCED_POLICY_PORT),
                PolicyViolation::IpLiteral => i18n.t(keys::NET_ADVANCED_POLICY_IP_LITERAL),
                PolicyViolation::HostNotAllowed => {
                    i18n.t(keys::NET_ADVANCED_POLICY_HOST_NOT_ALLOWED)
                }
                PolicyViolation::NonPublicAddress(class) => i18n.t_with(
                    keys::NET_ADVANCED_POLICY_NON_PUBLIC_ADDRESS,
                    &[("class", class.word())],
                ),
                PolicyViolation::TooManyRedirects => i18n.t_with(
                    keys::NET_ADVANCED_POLICY_TOO_MANY_REDIRECTS,
                    &[("max", &super::request::MAX_REDIRECTS.to_string())],
                ),
                PolicyViolation::Downgrade => i18n.t(keys::NET_ADVANCED_POLICY_DOWNGRADE),
                PolicyViolation::BadLocation => i18n.t(keys::NET_ADVANCED_POLICY_BAD_LOCATION),
                PolicyViolation::BadUrl => i18n.t(keys::NET_ADVANCED_POLICY_BAD_URL),
            },
            Self::Offline => i18n.t(keys::NET_ADVANCED_OFFLINE),
            Self::CaptivePortal => i18n.t(keys::NET_ADVANCED_CAPTIVE_PORTAL),
            Self::ProxyUnsupported(problem) => problem.text(i18n),
            Self::Dns => i18n.t(keys::NET_ADVANCED_DNS),
            Self::Connect => i18n.t(keys::NET_ADVANCED_CONNECT),
            Self::Tls(why) => i18n.t(match why {
                TlsFailure::UnknownIssuer => keys::NET_ADVANCED_TLS_UNKNOWN_ISSUER,
                TlsFailure::NameMismatch => keys::NET_ADVANCED_TLS_NAME_MISMATCH,
                TlsFailure::Expired => keys::NET_ADVANCED_TLS_EXPIRED,
                TlsFailure::Revoked => keys::NET_ADVANCED_TLS_REVOKED,
                TlsFailure::Other => keys::NET_ADVANCED_TLS_OTHER,
            }),
            Self::TimedOut(phase) => i18n.t(match phase {
                Phase::Resolve => keys::NET_ADVANCED_TIMED_OUT_RESOLVE,
                Phase::Connect => keys::NET_ADVANCED_TIMED_OUT_CONNECT,
                Phase::Total => keys::NET_ADVANCED_TIMED_OUT_TOTAL,
            }),
            Self::Stalled => i18n.t(keys::NET_ADVANCED_STALLED),
            Self::TooLarge { cap } => {
                i18n.t_with(keys::NET_ADVANCED_TOO_LARGE, &[("bytes", &cap.to_string())])
            }
            Self::Status(code) => {
                i18n.t_with(keys::NET_ADVANCED_STATUS, &[("code", &code.to_string())])
            }
            Self::Protocol(why) => i18n.t(match why {
                ProtocolProblem::UnaskedNotModified => {
                    keys::NET_ADVANCED_PROTOCOL_UNASKED_NOT_MODIFIED
                }
                ProtocolProblem::ContentEncoding => keys::NET_ADVANCED_PROTOCOL_CONTENT_ENCODING,
                ProtocolProblem::HeadersTooLarge => keys::NET_ADVANCED_PROTOCOL_HEADERS_TOO_LARGE,
                ProtocolProblem::Truncated => keys::NET_ADVANCED_PROTOCOL_TRUNCATED,
                ProtocolProblem::ProxyRefused => keys::NET_ADVANCED_PROTOCOL_PROXY_REFUSED,
                ProtocolProblem::Malformed => keys::NET_ADVANCED_PROTOCOL_MALFORMED,
            }),
            Self::HashMismatch => i18n.t(keys::NET_ADVANCED_HASH_MISMATCH),
            Self::Cancelled => i18n.t(keys::NET_ADVANCED_CANCELLED),
            Self::Io(kind) => i18n.t_with(keys::NET_ADVANCED_IO, &[("why", &kind.to_string())]),
        }
    }

    /// A fixed word for a log line or a report.
    pub fn word(&self) -> &'static str {
        match self {
            Self::Refused(_) => "refused",
            Self::Policy(_) => "policy",
            Self::Offline => "offline",
            Self::CaptivePortal => "captive-portal",
            Self::ProxyUnsupported(_) => "proxy-unsupported",
            Self::Dns => "dns",
            Self::Connect => "connect",
            Self::Tls(_) => "tls",
            Self::TimedOut(_) => "timed-out",
            Self::Stalled => "stalled",
            Self::TooLarge { .. } => "too-large",
            Self::Status(_) => "status",
            Self::Protocol(_) => "protocol",
            Self::HashMismatch => "hash-mismatch",
            Self::Cancelled => "cancelled",
            Self::Io(_) => "io",
        }
    }
}

impl From<PolicyViolation> for FetchError {
    fn from(why: PolicyViolation) -> Self {
        Self::Policy(why)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::proxy::{ProxyKind, ProxyVar};

    fn every_error() -> Vec<FetchError> {
        let mut all = vec![
            FetchError::Refused(Refusal::Seam),
            FetchError::Refused(Refusal::NoFixture(CallKind::ArchNews)),
            FetchError::Refused(Refusal::Consent),
            FetchError::Refused(Refusal::SourceOff),
            FetchError::Offline,
            FetchError::CaptivePortal,
            FetchError::ProxyUnsupported(ProxyProblem {
                var: ProxyVar::HttpsLower,
                kind: ProxyKind::Socks,
            }),
            FetchError::ProxyUnsupported(ProxyProblem {
                var: ProxyVar::AllUpper,
                kind: ProxyKind::Malformed,
            }),
            FetchError::Dns,
            FetchError::Connect,
            FetchError::Stalled,
            FetchError::TooLarge { cap: 1024 },
            FetchError::Status(503),
            FetchError::HashMismatch,
            FetchError::Cancelled,
            FetchError::Io(io::ErrorKind::ConnectionReset),
        ];
        for why in [
            PolicyViolation::Scheme,
            PolicyViolation::Port,
            PolicyViolation::IpLiteral,
            PolicyViolation::HostNotAllowed,
            PolicyViolation::NonPublicAddress(AddressClass::Private),
            PolicyViolation::TooManyRedirects,
            PolicyViolation::Downgrade,
            PolicyViolation::BadLocation,
            PolicyViolation::BadUrl,
        ] {
            all.push(FetchError::Policy(why));
        }
        for why in [
            TlsFailure::UnknownIssuer,
            TlsFailure::NameMismatch,
            TlsFailure::Expired,
            TlsFailure::Revoked,
            TlsFailure::Other,
        ] {
            all.push(FetchError::Tls(why));
        }
        for phase in [Phase::Resolve, Phase::Connect, Phase::Total] {
            all.push(FetchError::TimedOut(phase));
        }
        for why in [
            ProtocolProblem::UnaskedNotModified,
            ProtocolProblem::ContentEncoding,
            ProtocolProblem::HeadersTooLarge,
            ProtocolProblem::Truncated,
            ProtocolProblem::ProxyRefused,
            ProtocolProblem::Malformed,
        ] {
            all.push(FetchError::Protocol(why));
        }
        all
    }

    #[test]
    fn every_error_has_a_basic_and_a_detail_text_in_both_languages() {
        for language in ["en", "fr"] {
            let i18n = I18n::builtin_for(language);
            for error in every_error() {
                let detail = error.detail_text(&i18n);
                assert!(!detail.contains("store.net"), "{error:?}: {detail}");
                assert!(!detail.contains("{{"), "{error:?}: {detail}");
                match error.basic_text(&i18n) {
                    Some(basic) => assert!(!basic.contains("store.net"), "{error:?}"),
                    None => assert_eq!(error, FetchError::Cancelled),
                }
            }
        }
    }

    #[test]
    fn basic_says_offline_portal_proxy_or_not_answering() {
        let en = I18n::builtin_for("en");
        assert_eq!(
            FetchError::Offline.basic_text(&en).as_deref(),
            Some("You’re offline.")
        );
        assert_eq!(
            FetchError::CaptivePortal.basic_text(&en).as_deref(),
            Some("Sign in to the network first.")
        );
        let proxy = FetchError::ProxyUnsupported(ProxyProblem {
            var: ProxyVar::HttpsLower,
            kind: ProxyKind::Socks,
        });
        assert_eq!(
            proxy.basic_text(&en).as_deref(),
            Some("Your network settings use a type of proxy the Store can’t use.")
        );
        let fr = I18n::builtin_for("fr");
        assert!(proxy
            .basic_text(&fr)
            .unwrap()
            .starts_with("Vos réglages réseau utilisent un proxy"));
        for error in [
            FetchError::Tls(TlsFailure::UnknownIssuer),
            FetchError::Policy(PolicyViolation::Downgrade),
            FetchError::TooLarge { cap: 1 },
            FetchError::Protocol(ProtocolProblem::Malformed),
            FetchError::Dns,
            FetchError::Status(404),
        ] {
            assert_eq!(
                error.basic_text(&en).as_deref(),
                Some("The download server isn’t answering."),
                "{error:?}"
            );
        }
    }

    #[test]
    fn details_name_the_certificate_problem_plainly() {
        let en = I18n::builtin_for("en");
        let issuer = FetchError::Tls(TlsFailure::UnknownIssuer).detail_text(&en);
        assert!(issuer.contains("certificate"), "{issuer}");
        assert!(issuer.contains("company network"), "{issuer}");
        let name = FetchError::Tls(TlsFailure::NameMismatch).detail_text(&en);
        assert!(name.contains("another name"), "{name}");
        let proxy = FetchError::ProxyUnsupported(ProxyProblem {
            var: ProxyVar::AllUpper,
            kind: ProxyKind::Socks,
        })
        .detail_text(&en);
        assert!(
            proxy.contains("ALL_PROXY") && proxy.contains("SOCKS"),
            "{proxy}"
        );
    }

    #[test]
    fn only_reachability_failures_count_as_unreachable() {
        for error in every_error() {
            let expected = matches!(
                error,
                FetchError::Dns
                    | FetchError::Connect
                    | FetchError::TimedOut(_)
                    | FetchError::Stalled
            );
            assert_eq!(error.is_unreachable(), expected, "{error:?}");
        }
    }

    #[test]
    fn a_mirror_moves_on_unless_every_server_would_fail_alike() {
        assert!(FetchError::Dns.tries_next_server());
        assert!(FetchError::Status(404).tries_next_server());
        assert!(FetchError::Status(502).tries_next_server());
        assert!(FetchError::Tls(TlsFailure::Expired).tries_next_server());
        assert!(FetchError::Status(403).tries_next_server());
        assert!(!FetchError::Offline.tries_next_server());
        assert!(!FetchError::Cancelled.tries_next_server());
        assert!(!FetchError::Refused(Refusal::Seam).tries_next_server());
    }

    #[test]
    fn no_error_text_holds_what_it_could_leak() {
        // The variants carry no text: the Debug form is all fixed words.
        for error in every_error() {
            let shown = format!("{error} {error:?}");
            assert!(!shown.contains("://"), "{shown}");
            assert!(!shown.contains('@'), "{shown}");
        }
    }
}
