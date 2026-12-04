//! The egress table of a fetch or opt-in namespace
//! (`docs/privileged-helper.md` section 9.5): frozen text plus the host's
//! own networks ([`host_networks`]), loaded with `nft -f -`, then read back
//! with `nft -j list table inet hyprnux_aurbuild` and compared with what
//! was loaded. Any difference refuses (`build_check`, `network_setup`).
//!
//! The host's networks are each address and its on-link prefix, and the
//! destination of each route the host reaches without a gateway: pasta
//! copies the host's addresses with their prefixes, so without them a
//! namespace reaches every device of the host's links on 80 and 443 (a
//! global IPv6 /64, a public IPv4 LAN). A default route (`/0`) is never
//! one of them.
//!
//! The comparison is strict: the listing must hold this one table, its four
//! sets with exactly their elements, its two chains with their hook,
//! priority and policy, and each chain's rules in order, each rule's
//! expressions equal to the frozen ones. An object, a key or a value it
//! does not expect refuses. Only the handles, the `metainfo` object and the
//! order of a set's elements (nft lists an interval set sorted) are not
//! compared.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{self, Write as _};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use serde_json::{json, Map, Value};

use super::netlink::{
    HostDump, Reach, Route, RTN_ANYCAST, RTN_BROADCAST, RTN_LOCAL, RTN_UNICAST, RT_SCOPE_LINK,
};

/// The table's family and name.
pub const TABLE_FAMILY: &str = "inet";
pub const TABLE_NAME: &str = "hyprnux_aurbuild";

/// The most host prefixes of one family the table takes, once the ones
/// inside another are left out: more refuses.
pub const HOST_PREFIXES_MAX: usize = 256;

/// The most bytes of `nft -j list table` read back.
pub const LISTING_MAX: usize = 1024 * 1024;

/// The IPv4 blocks every namespace drops, as section 9.5 lists them.
pub const BLOCKED4: [(Ipv4Addr, u8); 14] = [
    (Ipv4Addr::new(0, 0, 0, 0), 8),
    (Ipv4Addr::new(10, 0, 0, 0), 8),
    (Ipv4Addr::new(100, 64, 0, 0), 10),
    (Ipv4Addr::new(127, 0, 0, 0), 8),
    (Ipv4Addr::new(169, 254, 0, 0), 16),
    (Ipv4Addr::new(172, 16, 0, 0), 12),
    (Ipv4Addr::new(192, 0, 0, 0), 24),
    (Ipv4Addr::new(192, 0, 2, 0), 24),
    (Ipv4Addr::new(192, 168, 0, 0), 16),
    (Ipv4Addr::new(198, 18, 0, 0), 15),
    (Ipv4Addr::new(198, 51, 100, 0), 24),
    (Ipv4Addr::new(203, 0, 113, 0), 24),
    (Ipv4Addr::new(224, 0, 0, 0), 4),
    (Ipv4Addr::new(240, 0, 0, 0), 4),
];

/// The IPv6 blocks every namespace drops.
pub const BLOCKED6: [(Ipv6Addr, u8); 10] = [
    (Ipv6Addr::new(0, 0, 0, 0, 0, 0, 0, 0), 127),
    (Ipv6Addr::new(0, 0, 0, 0, 0, 0xffff, 0, 0), 96),
    (Ipv6Addr::new(0x64, 0xff9b, 0, 0, 0, 0, 0, 0), 96),
    (Ipv6Addr::new(0x64, 0xff9b, 1, 0, 0, 0, 0, 0), 48),
    (Ipv6Addr::new(0x100, 0, 0, 0, 0, 0, 0, 0), 64),
    (Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 0), 32),
    (Ipv6Addr::new(0x2002, 0, 0, 0, 0, 0, 0, 0), 16),
    (Ipv6Addr::new(0xfc00, 0, 0, 0, 0, 0, 0, 0), 7),
    (Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 0), 10),
    (Ipv6Addr::new(0xff00, 0, 0, 0, 0, 0, 0, 0), 8),
];

/// [`BLOCKED4`] and [`BLOCKED6`] as the table's text spells them, the
/// design's text byte for byte (a test holds them to the arrays).
pub const BLOCKED4_TEXT: &str = "0.0.0.0/8, 10.0.0.0/8, 100.64.0.0/10, 127.0.0.0/8, \
     169.254.0.0/16, 172.16.0.0/12, 192.0.0.0/24, 192.0.2.0/24, 192.168.0.0/16, 198.18.0.0/15, \
     198.51.100.0/24, 203.0.113.0/24, 224.0.0.0/4, 240.0.0.0/4";
pub const BLOCKED6_TEXT: &str = "::/127, ::ffff:0:0/96, 64:ff9b::/96, 64:ff9b:1::/48, 100::/64, \
     2001:db8::/32, 2002::/16, fc00::/7, fe80::/10, ff00::/8";

/// The fixed resolvers (Quad9): port 53 to these only.
pub const DNS4: [Ipv4Addr; 2] = [Ipv4Addr::new(9, 9, 9, 9), Ipv4Addr::new(149, 112, 112, 112)];
pub const DNS6: [Ipv6Addr; 2] = [
    Ipv6Addr::new(0x2620, 0xfe, 0, 0, 0, 0, 0, 0xfe),
    Ipv6Addr::new(0x2620, 0xfe, 0, 0, 0, 0, 0, 9),
];

/// Why a table was not loaded, or what its listing did not match.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TableError {
    #[error("more than {HOST_PREFIXES_MAX} host prefixes of one family")]
    TooManyHostPrefixes,
    #[error("a host prefix of length 0, a whole family")]
    WholeFamily,
    #[error("a host prefix with host bits set: {0}")]
    NotMasked(String),
    #[error("the listing is over {LISTING_MAX} bytes")]
    ListingTooLarge,
    #[error("the listing is not nft's JSON: {0}")]
    NotJson(String),
    #[error("the listing differs: {0}")]
    Differs(String),
}

/// An address and its prefix length, host bits zero: its fields are
/// private and each constructor masks or refuses, and [`Ruleset::new`]
/// checks it again ([`TableError::NotMasked`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Prefix {
    addr: IpAddr,
    len: u8,
}

impl Prefix {
    /// `addr/len` when `len` fits the family and no host bit is set.
    pub fn new(addr: IpAddr, len: u8) -> Option<Self> {
        Self { addr, len }.is_masked().then_some(Self { addr, len })
    }

    /// Whether its length fits its family and no host bit is set: its own
    /// address, masked to the prefix, is itself.
    fn is_masked(self) -> bool {
        self.len <= family_len(self.addr) && self.masked(self.addr) == Some(self.addr)
    }

    /// `addr` with the bits below this prefix's length cleared, when it is
    /// of the same family.
    fn masked(self, addr: IpAddr) -> Option<IpAddr> {
        match addr {
            IpAddr::V4(one) if self.addr.is_ipv4() => {
                let mask = if self.len == 0 {
                    0
                } else {
                    u32::MAX << (32 - u32::from(self.len))
                };
                Some(IpAddr::V4(Ipv4Addr::from(u32::from(one) & mask)))
            }
            IpAddr::V6(one) if self.addr.is_ipv6() => {
                let mask = if self.len == 0 {
                    0
                } else {
                    u128::MAX << (128 - u32::from(self.len))
                };
                Some(IpAddr::V6(Ipv6Addr::from(u128::from(one) & mask)))
            }
            _ => None,
        }
    }

    /// One address, its full length.
    pub fn host(addr: IpAddr) -> Self {
        Self {
            addr,
            len: family_len(addr),
        }
    }

    /// The network of `addr`/`len`: `addr` with its host bits cleared. None
    /// for a length of 0 (a default, never a network the table blocks) or
    /// past the family's.
    pub fn network(addr: IpAddr, len: u8) -> Option<Self> {
        if len == 0 || len > family_len(addr) {
            return None;
        }
        let prefix = Self { addr, len };
        prefix.masked(addr).map(|addr| Self { addr, len })
    }

    /// Whether `addr` is inside this prefix.
    pub fn contains(self, addr: IpAddr) -> bool {
        self.masked(addr) == Some(self.addr)
    }

    /// Whether `other` is inside this prefix (or is it).
    fn covers(self, other: Prefix) -> bool {
        self.len <= other.len && self.contains(other.addr)
    }

    /// Its two halves, one bit longer; None for a single address.
    fn halves(self) -> Option<(Self, Self)> {
        let len = self
            .len
            .checked_add(1)
            .filter(|&len| len <= family_len(self.addr))?;
        let high = match self.addr {
            IpAddr::V4(v4) => IpAddr::V4(Ipv4Addr::from(
                u32::from(v4) | (1u32 << (32 - u32::from(len))),
            )),
            IpAddr::V6(v6) => IpAddr::V6(Ipv6Addr::from(
                u128::from(v6) | (1u128 << (128 - u32::from(len))),
            )),
        };
        Some((
            Self {
                addr: self.addr,
                len,
            },
            Self { addr: high, len },
        ))
    }
}

/// `addr/len`, or `addr` alone for a single address: as nft reads it.
impl fmt::Display for Prefix {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.len == family_len(self.addr) {
            write!(f, "{}", self.addr)
        } else {
            write!(f, "{}/{}", self.addr, self.len)
        }
    }
}

/// An address family's full length: 32 or 128.
fn family_len(addr: IpAddr) -> u8 {
    if addr.is_ipv4() {
        32
    } else {
        128
    }
}

/// Whether the host reaches `route`'s destination on a link: its scope is
/// the link's, or it is delivered on a link (unicast, local, broadcast,
/// anycast) with no gateway. A route whose next hops are a nexthop object
/// (`RTA_NH_ID`) names no gateway here, so it counts: blocking too much
/// only fails a fetch.
fn on_link(route: &Route, reach: &Reach) -> bool {
    reach.scope == RT_SCOPE_LINK
        || (!reach.gateway
            && matches!(
                route.kind,
                RTN_UNICAST | RTN_LOCAL | RTN_BROADCAST | RTN_ANYCAST
            ))
}

/// The host's networks the table blocks besides its frozen blocks: each
/// address alone and its prefix's network, and each on-link route's
/// destination ([`on_link`]). A length of 0 is never a network
/// ([`Prefix::network`]): an address `/0` adds itself alone, and a default
/// route (no destination, or `/0`) nothing.
pub fn host_networks(host: &HostDump) -> Vec<Prefix> {
    let mut out = Vec::new();
    for addr in &host.addrs {
        for one in [addr.address, addr.local].into_iter().flatten() {
            out.push(Prefix::host(one));
            out.extend(Prefix::network(one, addr.prefix_len));
        }
    }
    for (route, reach) in &host.routes {
        if let Some((dst, len)) = route.dst {
            if on_link(route, reach) {
                out.extend(Prefix::network(dst, len));
            }
        }
    }
    out
}

/// The parts of `prefix` outside every one of `blocks`: none when a block
/// covers it, itself when it overlaps none, else its halves' parts (an
/// interval set refuses two overlapping elements).
fn outside(prefix: Prefix, blocks: &[Prefix], out: &mut Vec<Prefix>) {
    if blocks.iter().any(|block| block.covers(prefix)) {
        return;
    }
    if !blocks.iter().any(|block| prefix.covers(*block)) {
        out.push(prefix);
        return;
    }
    // It covers a longer block, so it is no single address.
    if let Some((low, high)) = prefix.halves() {
        outside(low, blocks, out);
        outside(high, blocks, out);
    }
}

/// `prefixes` without the ones inside another: sorted by address then
/// length, a prefix inside an earlier one is inside the last one kept.
fn widest(prefixes: BTreeSet<Prefix>) -> BTreeSet<Prefix> {
    let mut kept: Vec<Prefix> = Vec::new();
    for prefix in prefixes {
        if kept.last().is_none_or(|last| !last.covers(prefix)) {
            kept.push(prefix);
        }
    }
    kept.into_iter().collect()
}

fn blocked4() -> impl Iterator<Item = Prefix> {
    BLOCKED4.into_iter().map(|(addr, len)| Prefix {
        addr: IpAddr::V4(addr),
        len,
    })
}

fn blocked6() -> impl Iterator<Item = Prefix> {
    BLOCKED6.into_iter().map(|(addr, len)| Prefix {
        addr: IpAddr::V6(addr),
        len,
    })
}

/// The table one namespace gets: the frozen part and the host's networks,
/// each cut to its parts outside the frozen blocks, and each once and not
/// inside another (an interval set refuses two overlapping elements).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ruleset {
    host4: BTreeSet<Prefix>,
    host6: BTreeSet<Prefix>,
}

impl Ruleset {
    /// A prefix of length 0 refuses ([`TableError::WholeFamily`]): no host
    /// network is a whole family. So does one with a host bit set
    /// ([`TableError::NotMasked`]): nft would read it as another network.
    pub fn new(host: impl IntoIterator<Item = Prefix>) -> Result<Self, TableError> {
        let blocks4: Vec<Prefix> = blocked4().collect();
        let blocks6: Vec<Prefix> = blocked6().collect();
        let mut host4 = BTreeSet::new();
        let mut host6 = BTreeSet::new();
        let mut parts = Vec::new();
        for prefix in host {
            if prefix.len == 0 {
                return Err(TableError::WholeFamily);
            }
            if !prefix.is_masked() {
                return Err(TableError::NotMasked(prefix.to_string()));
            }
            parts.clear();
            if prefix.addr.is_ipv4() {
                outside(prefix, &blocks4, &mut parts);
                host4.extend(parts.iter().copied());
            } else {
                outside(prefix, &blocks6, &mut parts);
                host6.extend(parts.iter().copied());
            }
        }
        let (host4, host6) = (widest(host4), widest(host6));
        if host4.len() > HOST_PREFIXES_MAX || host6.len() > HOST_PREFIXES_MAX {
            return Err(TableError::TooManyHostPrefixes);
        }
        Ok(Self { host4, host6 })
    }

    /// The table of the host's networks ([`host_networks`]).
    pub fn of_host(host: &HostDump) -> Result<Self, TableError> {
        Self::new(host_networks(host))
    }

    /// The host prefixes the table drops besides the frozen blocks.
    pub fn host_prefixes(&self) -> impl Iterator<Item = Prefix> + '_ {
        self.host4.iter().chain(&self.host6).copied()
    }

    fn elements4(&self) -> Vec<Prefix> {
        blocked4().chain(self.host4.iter().copied()).collect()
    }

    fn elements6(&self) -> Vec<Prefix> {
        blocked6().chain(self.host6.iter().copied()).collect()
    }

    /// What `nft -f -` reads to replace the loaded table with this one: the
    /// old one deleted and this one made in one transaction, so the
    /// namespace is never without a table (and a missing one refuses).
    pub fn reload_text(&self) -> String {
        format!("delete table {TABLE_FAMILY} {TABLE_NAME}\n{}", self.text())
    }

    /// What `nft -f -` reads on stdin.
    pub fn text(&self) -> String {
        let hosts = |hosts: Vec<String>| {
            hosts
                .into_iter()
                .map(|host| format!(", {host}"))
                .collect::<String>()
        };
        let mut text = String::new();
        let _ = write!(
            text,
            "table inet {TABLE_NAME} {{\n\
             \x20 set blocked4 {{ type ipv4_addr; flags interval; elements = {{ {BLOCKED4_TEXT}{} }} }}\n\
             \x20 set blocked6 {{ type ipv6_addr; flags interval; elements = {{ {BLOCKED6_TEXT}{} }} }}\n\
             \x20 set dns4 {{ type ipv4_addr; elements = {{ 9.9.9.9, 149.112.112.112 }} }}\n\
             \x20 set dns6 {{ type ipv6_addr; elements = {{ 2620:fe::fe, 2620:fe::9 }} }}\n",
            hosts(self.host4.iter().map(ToString::to_string).collect()),
            hosts(self.host6.iter().map(ToString::to_string).collect()),
        );
        text.push_str(
            "  chain output { type filter hook output priority filter; policy drop;\n\
             \x20   oif \"lo\" accept\n\
             \x20   ct state established,related accept\n\
             \x20   icmpv6 type { nd-neighbor-solicit, nd-neighbor-advert, nd-router-solicit } accept\n\
             \x20   ip daddr @dns4 meta l4proto { tcp, udp } th dport 53 accept\n\
             \x20   ip6 daddr @dns6 meta l4proto { tcp, udp } th dport 53 accept\n\
             \x20   ip daddr @blocked4 drop\n\
             \x20   ip6 daddr @blocked6 drop\n\
             \x20   tcp dport { 80, 443 } ct state new accept\n\
             \x20 }\n\
             \x20 chain input { type filter hook input priority filter; policy drop;\n\
             \x20   iif \"lo\" accept\n\
             \x20   ct state established,related accept\n\
             \x20   icmpv6 type { nd-neighbor-solicit, nd-neighbor-advert, nd-router-advert } accept\n\
             \x20 }\n\
             }\n",
        );
        text
    }

    /// What the listing must say, as the comparison reads it.
    fn expected(&self) -> Listing {
        let set = |kind: &str, interval: bool, elements: Vec<Prefix>| SetListing {
            kind: kind.to_string(),
            flags: if interval {
                vec!["interval".to_string()]
            } else {
                Vec::new()
            },
            elements: elements.into_iter().collect(),
        };
        let mut sets = BTreeMap::new();
        sets.insert(
            "blocked4".to_string(),
            set("ipv4_addr", true, self.elements4()),
        );
        sets.insert(
            "blocked6".to_string(),
            set("ipv6_addr", true, self.elements6()),
        );
        sets.insert(
            "dns4".to_string(),
            set(
                "ipv4_addr",
                false,
                DNS4.iter().map(|&a| Prefix::host(IpAddr::V4(a))).collect(),
            ),
        );
        sets.insert(
            "dns6".to_string(),
            set(
                "ipv6_addr",
                false,
                DNS6.iter().map(|&a| Prefix::host(IpAddr::V6(a))).collect(),
            ),
        );
        let chain = |hook: &str| ChainListing {
            kind: "filter".to_string(),
            hook: hook.to_string(),
            prio: 0,
            policy: "drop".to_string(),
        };
        let mut chains = BTreeMap::new();
        chains.insert("output".to_string(), chain("output"));
        chains.insert("input".to_string(), chain("input"));
        let mut rules = BTreeMap::new();
        rules.insert("output".to_string(), output_rules());
        rules.insert("input".to_string(), input_rules());
        Listing {
            tables: 1,
            sets,
            chains,
            rules,
        }
    }

    /// Compares `nft -j list table inet hyprnux_aurbuild`'s stdout with
    /// this table.
    pub fn check_listing(&self, stdout: &[u8]) -> Result<(), TableError> {
        if stdout.len() > LISTING_MAX {
            return Err(TableError::ListingTooLarge);
        }
        let listing = Listing::read(stdout)?;
        let expected = self.expected();
        if listing.tables != expected.tables {
            return Err(differs(format!("{} tables", listing.tables)));
        }
        if listing.sets != expected.sets {
            return Err(differs("the sets"));
        }
        if listing.chains != expected.chains {
            return Err(differs("the chains"));
        }
        if listing.rules != expected.rules {
            return Err(differs("the rules"));
        }
        Ok(())
    }
}

fn differs(what: impl Into<String>) -> TableError {
    TableError::Differs(what.into())
}

fn ip_daddr(family: &str, set: &str) -> Value {
    json!({"match": {"op": "==", "left": {"payload": {"protocol": family, "field": "daddr"}}, "right": format!("@{set}")}})
}

fn ct_state(right: Value) -> Value {
    json!({"match": {"op": "in", "left": {"ct": {"key": "state"}}, "right": right}})
}

fn dns_rule(family: &str, set: &str) -> Vec<Value> {
    vec![
        ip_daddr(family, set),
        json!({"match": {"op": "==", "left": {"meta": {"key": "l4proto"}}, "right": {"set": ["tcp", "udp"]}}}),
        json!({"match": {"op": "==", "left": {"payload": {"protocol": "th", "field": "dport"}}, "right": 53}}),
        json!({"accept": null}),
    ]
}

fn icmpv6(types: [&str; 3]) -> Vec<Value> {
    vec![
        json!({"match": {"op": "==", "left": {"payload": {"protocol": "icmpv6", "field": "type"}}, "right": {"set": types}}}),
        json!({"accept": null}),
    ]
}

/// The output chain's rules as nft lists them (nftables 1.1's JSON):
/// implicit protocol dependencies left out, anonymous sets sorted by value.
fn output_rules() -> Vec<Vec<Value>> {
    vec![
        vec![
            json!({"match": {"op": "==", "left": {"meta": {"key": "oif"}}, "right": "lo"}}),
            json!({"accept": null}),
        ],
        vec![
            ct_state(json!(["established", "related"])),
            json!({"accept": null}),
        ],
        icmpv6([
            "nd-router-solicit",
            "nd-neighbor-solicit",
            "nd-neighbor-advert",
        ]),
        dns_rule("ip", "dns4"),
        dns_rule("ip6", "dns6"),
        vec![ip_daddr("ip", "blocked4"), json!({"drop": null})],
        vec![ip_daddr("ip6", "blocked6"), json!({"drop": null})],
        vec![
            json!({"match": {"op": "==", "left": {"payload": {"protocol": "tcp", "field": "dport"}}, "right": {"set": [80, 443]}}}),
            ct_state(json!("new")),
            json!({"accept": null}),
        ],
    ]
}

fn input_rules() -> Vec<Vec<Value>> {
    vec![
        vec![
            json!({"match": {"op": "==", "left": {"meta": {"key": "iif"}}, "right": "lo"}}),
            json!({"accept": null}),
        ],
        vec![
            ct_state(json!(["established", "related"])),
            json!({"accept": null}),
        ],
        icmpv6([
            "nd-router-advert",
            "nd-neighbor-solicit",
            "nd-neighbor-advert",
        ]),
    ]
}

#[derive(Debug, PartialEq, Eq)]
struct SetListing {
    kind: String,
    flags: Vec<String>,
    elements: BTreeSet<Prefix>,
}

#[derive(Debug, PartialEq, Eq)]
struct ChainListing {
    kind: String,
    hook: String,
    prio: i64,
    policy: String,
}

/// A listing, read into what is compared.
#[derive(Debug, PartialEq, Eq)]
struct Listing {
    tables: usize,
    sets: BTreeMap<String, SetListing>,
    chains: BTreeMap<String, ChainListing>,
    rules: BTreeMap<String, Vec<Vec<Value>>>,
}

/// An object's keys must all be in `allowed`.
fn only_keys(object: &Map<String, Value>, allowed: &[&str], what: &str) -> Result<(), TableError> {
    match object.keys().find(|key| !allowed.contains(&key.as_str())) {
        Some(key) => Err(differs(format!("{what} has {key:?}"))),
        None => Ok(()),
    }
}

fn text<'a>(object: &'a Map<String, Value>, key: &str, what: &str) -> Result<&'a str, TableError> {
    object
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| differs(format!("{what} without its {key}")))
}

/// The object is of this table.
fn in_table(object: &Map<String, Value>, what: &str) -> Result<(), TableError> {
    if text(object, "family", what)? != TABLE_FAMILY || text(object, "table", what)? != TABLE_NAME {
        return Err(differs(format!("a {what} of another table")));
    }
    Ok(())
}

/// One element of a set: an address, or `{"prefix":{"addr":…,"len":…}}`.
fn element(value: &Value) -> Result<Prefix, TableError> {
    let bad = || differs("a set element");
    if let Some(text) = value.as_str() {
        let addr: IpAddr = text.parse().map_err(|_| bad())?;
        return Ok(Prefix::host(addr));
    }
    let object = value.as_object().ok_or_else(bad)?;
    only_keys(object, &["prefix"], "a set element")?;
    let prefix = object
        .get("prefix")
        .and_then(Value::as_object)
        .ok_or_else(bad)?;
    only_keys(prefix, &["addr", "len"], "a prefix")?;
    let addr: IpAddr = prefix
        .get("addr")
        .and_then(Value::as_str)
        .ok_or_else(bad)?
        .parse()
        .map_err(|_| bad())?;
    let len = prefix
        .get("len")
        .and_then(Value::as_u64)
        .and_then(|len| u8::try_from(len).ok())
        .ok_or_else(bad)?;
    Prefix::new(addr, len).ok_or_else(bad)
}

impl Listing {
    fn read(stdout: &[u8]) -> Result<Self, TableError> {
        let doc: Value =
            serde_json::from_slice(stdout).map_err(|why| TableError::NotJson(why.to_string()))?;
        let top = doc
            .as_object()
            .ok_or_else(|| TableError::NotJson("not an object".to_string()))?;
        only_keys(top, &["nftables"], "the listing")?;
        let items = top
            .get("nftables")
            .and_then(Value::as_array)
            .ok_or_else(|| TableError::NotJson("no nftables list".to_string()))?;
        let mut listing = Listing {
            tables: 0,
            sets: BTreeMap::new(),
            chains: BTreeMap::new(),
            rules: BTreeMap::new(),
        };
        for item in items {
            let object = item
                .as_object()
                .filter(|object| object.len() == 1)
                .ok_or_else(|| differs("an item"))?;
            let (kind, body) = object.iter().next().ok_or_else(|| differs("an item"))?;
            let body = body.as_object().ok_or_else(|| differs("an item"))?;
            match kind.as_str() {
                "metainfo" => {}
                "table" => {
                    only_keys(body, &["family", "name", "handle"], "the table")?;
                    if text(body, "family", "the table")? != TABLE_FAMILY
                        || text(body, "name", "the table")? != TABLE_NAME
                    {
                        return Err(differs("another table"));
                    }
                    listing.tables += 1;
                }
                "set" => {
                    only_keys(
                        body,
                        &["family", "name", "table", "type", "handle", "flags", "elem"],
                        "a set",
                    )?;
                    in_table(body, "set")?;
                    let name = text(body, "name", "a set")?.to_string();
                    let flags = match body.get("flags") {
                        None => Vec::new(),
                        Some(Value::String(flag)) => vec![flag.clone()],
                        Some(Value::Array(flags)) => flags
                            .iter()
                            .map(|flag| flag.as_str().map(str::to_string))
                            .collect::<Option<Vec<_>>>()
                            .ok_or_else(|| differs("a set's flags"))?,
                        Some(_) => return Err(differs("a set's flags")),
                    };
                    let elements = match body.get("elem") {
                        None => BTreeSet::new(),
                        Some(Value::Array(items)) => {
                            let mut elements = BTreeSet::new();
                            for item in items {
                                if !elements.insert(element(item)?) {
                                    return Err(differs("a set element twice"));
                                }
                            }
                            elements
                        }
                        Some(_) => return Err(differs("a set's elements")),
                    };
                    let set = SetListing {
                        kind: text(body, "type", "a set")?.to_string(),
                        flags,
                        elements,
                    };
                    if listing.sets.insert(name, set).is_some() {
                        return Err(differs("a set twice"));
                    }
                }
                "chain" => {
                    only_keys(
                        body,
                        &[
                            "family", "table", "name", "handle", "type", "hook", "prio", "policy",
                        ],
                        "a chain",
                    )?;
                    in_table(body, "chain")?;
                    let chain = ChainListing {
                        kind: text(body, "type", "a chain")?.to_string(),
                        hook: text(body, "hook", "a chain")?.to_string(),
                        prio: body
                            .get("prio")
                            .and_then(Value::as_i64)
                            .ok_or_else(|| differs("a chain's priority"))?,
                        policy: text(body, "policy", "a chain")?.to_string(),
                    };
                    let name = text(body, "name", "a chain")?.to_string();
                    if listing.chains.insert(name, chain).is_some() {
                        return Err(differs("a chain twice"));
                    }
                }
                "rule" => {
                    only_keys(
                        body,
                        &["family", "table", "chain", "handle", "expr"],
                        "a rule",
                    )?;
                    in_table(body, "rule")?;
                    let chain = text(body, "chain", "a rule")?.to_string();
                    let expr = body
                        .get("expr")
                        .and_then(Value::as_array)
                        .ok_or_else(|| differs("a rule without expressions"))?
                        .clone();
                    listing.rules.entry(chain).or_default().push(expr);
                }
                other => return Err(differs(format!("an object {other:?}"))),
            }
        }
        Ok(listing)
    }
}

#[cfg(test)]
pub(in crate::helper::aur) mod tests;
