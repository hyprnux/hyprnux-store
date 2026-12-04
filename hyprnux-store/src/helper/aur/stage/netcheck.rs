//! The network rule a recipe-code step holds its namespace to before any
//! recipe code (MUST h, `docs/privileged-helper.md` section 9.3), read
//! by container root over rtnetlink:
//!
//! - never the fetch namespace (its cookie, recorded at the cut);
//! - unticked: exactly `lo`, every address on it, no route but loopback;
//! - ticked: the namespace root made for this node, by its cookie.
//!
//! By cookie, never by inode: a fresh `--private-network` namespace can
//! get the dead fetch namespace's inode, never its cookie.

use super::plan::NetRule;
use crate::helper::aur::net::netlink::{check_lo_only, Dump, NetnsCookie, NotLoOnly};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NetCheckError {
    #[error("the step runs in the fetch namespace")]
    FetchNamespace,
    #[error("the namespace is not lo only: {0}")]
    NotLoOnly(#[from] NotLoOnly),
    #[error("the namespace is {got}, not the opt-in one ({want})")]
    WrongOptin { got: NetnsCookie, want: NetnsCookie },
}

/// `own` is the cookie of the stage's network namespace; `dump` its links,
/// addresses and routes.
pub fn check(rule: &NetRule, own: NetnsCookie, dump: &Dump) -> Result<(), NetCheckError> {
    if rule.fetch_cookie == Some(own) {
        return Err(NetCheckError::FetchNamespace);
    }
    match rule.optin_cookie {
        None => Ok(check_lo_only(dump)?),
        Some(want) if want == own => Ok(()),
        Some(want) => Err(NetCheckError::WrongOptin { got: own, want }),
    }
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr};

    use super::*;
    use crate::helper::aur::net::netlink::{Addr, Link, Route};

    const fn c(raw: u64) -> NetnsCookie {
        NetnsCookie::of(raw)
    }

    fn lo_only() -> Dump {
        Dump {
            links: vec![Link {
                index: 1,
                name: "lo".into(),
                flags: 1,
            }],
            addrs: vec![Addr {
                family: 2,
                prefix_len: 8,
                index: 1,
                address: Some(IpAddr::V4(Ipv4Addr::LOCALHOST)),
                local: Some(IpAddr::V4(Ipv4Addr::LOCALHOST)),
            }],
            routes: vec![Route {
                family: 2,
                kind: 2,
                table: 255,
                dst: Some((IpAddr::V4(Ipv4Addr::LOCALHOST), 8)),
                oifs: vec![1],
            }],
        }
    }

    const OFFLINE: NetRule = NetRule {
        fetch_cookie: Some(c(40)),
        optin_cookie: None,
    };

    #[test]
    fn an_unticked_step_needs_lo_only_and_not_the_fetch_namespace() {
        assert_eq!(check(&OFFLINE, c(41), &lo_only()), Ok(()));
        let none = NetRule {
            fetch_cookie: None,
            optin_cookie: None,
        };
        assert_eq!(check(&none, c(40), &lo_only()), Ok(()));
        assert_eq!(
            check(&OFFLINE, c(40), &lo_only()),
            Err(NetCheckError::FetchNamespace)
        );

        let mut extra = lo_only();
        extra.links.push(Link {
            index: 2,
            name: "eth0".into(),
            flags: 0,
        });
        assert!(matches!(
            check(&OFFLINE, c(41), &extra),
            Err(NetCheckError::NotLoOnly(NotLoOnly::Links(2)))
        ));

        let mut default = lo_only();
        default.routes.push(Route {
            family: 2,
            kind: 1,
            table: 254,
            dst: None,
            oifs: vec![1],
        });
        assert_eq!(
            check(&OFFLINE, c(41), &default),
            Err(NetCheckError::NotLoOnly(NotLoOnly::Route))
        );

        let mut address = lo_only();
        address.addrs[0].index = 3;
        assert_eq!(
            check(&OFFLINE, c(41), &address),
            Err(NetCheckError::NotLoOnly(NotLoOnly::Address(3)))
        );
    }

    #[test]
    fn a_ticked_step_needs_its_own_namespace() {
        let ticked = NetRule {
            fetch_cookie: Some(c(40)),
            optin_cookie: Some(c(50)),
        };
        let mut wide = lo_only();
        wide.links.push(Link {
            index: 2,
            name: "tap0".into(),
            flags: 1,
        });
        assert_eq!(check(&ticked, c(50), &wide), Ok(()));
        assert_eq!(
            check(&ticked, c(51), &wide),
            Err(NetCheckError::WrongOptin {
                got: c(51),
                want: c(50)
            })
        );
        assert_eq!(
            check(&ticked, c(40), &wide),
            Err(NetCheckError::FetchNamespace)
        );
        // A plan naming the fetch namespace as the opt-in one never passes.
        let same = NetRule {
            fetch_cookie: Some(c(40)),
            optin_cookie: Some(c(40)),
        };
        assert_eq!(
            check(&same, c(40), &wide),
            Err(NetCheckError::FetchNamespace)
        );
    }
}
