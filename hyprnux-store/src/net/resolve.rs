//! The resolved-address check. The lookup itself is the system's
//! (getaddrinfo, through the library's resolver: `/etc/hosts`, nss and
//! systemd-resolved apply); the decision is ours, and the transport
//! connects only to the addresses this check passed (`real.rs` names the
//! library code that holds that).
//!
//! Under [`AddressRule::PublicOnly`] one non-public answer refuses the
//! whole name: a mixed answer is a rebinding attempt or a broken zone,
//! and dropping the private answers would still let a later lookup pick
//! them. Behind a proxy the target is not resolved here (the proxy
//! resolves it), and only the proxy's own name skips the check; a target
//! that `no_proxy` sends direct is checked like any other.

use std::net::IpAddr;

use super::address::{classify, AddressClass};
use super::error::{FetchError, PolicyViolation};
use super::proxy::HttpProxy;
use super::url::Host;

/// Which addresses a hop may connect to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddressRule {
    /// Public unicast only ([`super::address`]).
    PublicOnly,
    /// Any: the administrator's mirror, on its own host.
    AdminTrusted,
}

/// What one resolver does with every name it is asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ResolverPolicy {
    /// A direct transport: every name gets this rule.
    Direct(AddressRule),
    /// A transport through `proxy`: the proxy's own authority is not
    /// checked (it is the user's configuration); any other name is held
    /// to public addresses.
    Proxied(HttpProxy),
}

impl ResolverPolicy {
    /// The rule for `host:port`, or `None` for no check.
    pub(crate) fn rule_for(&self, host: &Host, port: u16) -> Option<AddressRule> {
        match self {
            Self::Direct(rule) => Some(*rule),
            Self::Proxied(proxy) if proxy.is_authority(host, port) => None,
            Self::Proxied(_) => Some(AddressRule::PublicOnly),
        }
    }
}

/// `addresses` under `rule`: the name is refused when none came back, or
/// when one is not public under [`AddressRule::PublicOnly`].
pub(crate) fn check_addresses(rule: AddressRule, addresses: &[IpAddr]) -> Result<(), FetchError> {
    if addresses.is_empty() {
        return Err(FetchError::Dns);
    }
    if rule == AddressRule::AdminTrusted {
        return Ok(());
    }
    match addresses
        .iter()
        .map(|address| classify(*address))
        .find(|class| *class != AddressClass::Public)
    {
        Some(class) => Err(FetchError::Policy(PolicyViolation::NonPublicAddress(class))),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::proxy::{ProxyEnv, Route};
    use crate::net::url::Url;

    fn addresses(texts: &[&str]) -> Vec<IpAddr> {
        texts.iter().map(|text| text.parse().unwrap()).collect()
    }

    #[test]
    fn all_public_passes() {
        let public = addresses(&["95.217.163.246", "2a01:4f9:c010:6b1f::1"]);
        assert_eq!(check_addresses(AddressRule::PublicOnly, &public), Ok(()));
    }

    #[test]
    fn one_private_answer_refuses_the_name() {
        let mixed = addresses(&["95.217.163.246", "10.0.0.7"]);
        assert_eq!(
            check_addresses(AddressRule::PublicOnly, &mixed),
            Err(FetchError::Policy(PolicyViolation::NonPublicAddress(
                AddressClass::Private
            )))
        );
        let mapped = addresses(&["::ffff:127.0.0.1"]);
        assert_eq!(
            check_addresses(AddressRule::PublicOnly, &mapped),
            Err(FetchError::Policy(PolicyViolation::NonPublicAddress(
                AddressClass::Loopback
            )))
        );
    }

    #[test]
    fn no_answer_is_a_name_not_found() {
        assert_eq!(
            check_addresses(AddressRule::PublicOnly, &[]),
            Err(FetchError::Dns)
        );
        assert_eq!(
            check_addresses(AddressRule::AdminTrusted, &[]),
            Err(FetchError::Dns)
        );
    }

    #[test]
    fn the_administrators_mirror_may_be_private() {
        let lan = addresses(&["192.168.1.10", "fe80::1"]);
        assert_eq!(check_addresses(AddressRule::AdminTrusted, &lan), Ok(()));
    }

    #[test]
    fn only_the_proxy_authority_skips_the_check() {
        let env = ProxyEnv::from_lookup(|name| {
            (name == "https_proxy").then(|| "http://10.0.0.1:3128".to_string())
        });
        let target = Url::parse("https://archlinux.org/").unwrap();
        let Ok(Route::Via(proxy)) = env.route(&target) else {
            panic!("expected the proxy");
        };
        let policy = ResolverPolicy::Proxied(proxy.clone());
        let proxy_host = Host::V4("10.0.0.1".parse().unwrap());
        assert_eq!(policy.rule_for(&proxy_host, 3128), None);
        // The same host on another port, or any other name: checked.
        assert_eq!(
            policy.rule_for(&proxy_host, 80),
            Some(AddressRule::PublicOnly)
        );
        assert_eq!(
            policy.rule_for(&Host::Name("archlinux.org".into()), 443),
            Some(AddressRule::PublicOnly)
        );
        let direct = ResolverPolicy::Direct(AddressRule::PublicOnly);
        assert_eq!(
            direct.rule_for(&proxy_host, 3128),
            Some(AddressRule::PublicOnly)
        );
    }
}
