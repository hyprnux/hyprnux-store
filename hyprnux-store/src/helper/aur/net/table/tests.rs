use super::*;
use crate::helper::aur::net::netlink::Addr;

fn ip(text: &str) -> IpAddr {
    text.parse().unwrap()
}

/// An address `text`/`len`, both attributes.
fn address(text: &str, len: u8) -> Addr {
    let addr = ip(text);
    Addr {
        family: if addr.is_ipv4() { 2 } else { 10 },
        prefix_len: len,
        index: 2,
        address: Some(addr),
        local: Some(addr),
    }
}

/// A route of type `kind` to `dst`, with its reach.
fn route(dst: Option<(&str, u8)>, kind: u8, scope: u8, gateway: bool) -> (Route, Reach) {
    let dst = dst.map(|(text, len)| (ip(text), len));
    let route = Route {
        family: if dst.is_some_and(|(addr, _)| addr.is_ipv6()) {
            10
        } else {
            2
        },
        kind,
        table: 254,
        dst,
        oifs: vec![2],
    };
    (route, Reach { scope, gateway })
}

/// The host of every kind: addresses covered by a block, twice, a public
/// /24, a global /64, a point-to-point /32; a link route, an RA route, a
/// gateway route and default routes.
pub(in crate::helper::aur) fn host() -> HostDump {
    HostDump {
        addrs: vec![
            address("203.0.113.9", 24),  // covered by a documentation block
            address("192.168.1.20", 24), // covered by a private block
            address("81.2.3.4", 24),
            address("81.2.3.4", 24), // twice
            address("31.4.5.6", 32), // alone on its link
            address("2a01:e0a:1:2::5", 64),
            address("fe80::1", 64), // link-local, covered
            address("::1", 128),    // covered by ::/127
        ],
        routes: vec![
            route(Some(("5.6.7.0", 24)), RTN_UNICAST, RT_SCOPE_LINK, false),
            route(Some(("2a01:e0a:1:3::", 64)), RTN_UNICAST, 0, false),
            route(Some(("8.8.0.0", 16)), RTN_UNICAST, 0, true),
            route(None, RTN_UNICAST, 0, true),
            route(None, RTN_UNICAST, RT_SCOPE_LINK, false),
        ],
    }
}

fn ruleset() -> Ruleset {
    Ruleset::of_host(&host()).unwrap()
}

impl Ruleset {
    /// Whether the table drops a new connection to `addr`: an element of
    /// its family's blocked set holds it.
    fn drops(&self, addr: IpAddr) -> bool {
        let elements = if addr.is_ipv4() {
            self.elements4()
        } else {
            self.elements6()
        };
        elements.iter().any(|element| element.contains(addr))
    }
}

fn ruleset_of(addrs: Vec<Addr>, routes: Vec<(Route, Reach)>) -> Ruleset {
    Ruleset::of_host(&HostDump { addrs, routes }).unwrap()
}

#[test]
fn the_table_text_is_frozen() {
    let want = "table inet hyprnux_aurbuild {
  set blocked4 { type ipv4_addr; flags interval; elements = { 0.0.0.0/8, 10.0.0.0/8, 100.64.0.0/10, 127.0.0.0/8, 169.254.0.0/16, 172.16.0.0/12, 192.0.0.0/24, 192.0.2.0/24, 192.168.0.0/16, 198.18.0.0/15, 198.51.100.0/24, 203.0.113.0/24, 224.0.0.0/4, 240.0.0.0/4, 5.6.7.0/24, 31.4.5.6, 81.2.3.0/24 } }
  set blocked6 { type ipv6_addr; flags interval; elements = { ::/127, ::ffff:0:0/96, 64:ff9b::/96, 64:ff9b:1::/48, 100::/64, 2001:db8::/32, 2002::/16, fc00::/7, fe80::/10, ff00::/8, 2a01:e0a:1:2::/64, 2a01:e0a:1:3::/64 } }
  set dns4 { type ipv4_addr; elements = { 9.9.9.9, 149.112.112.112 } }
  set dns6 { type ipv6_addr; elements = { 2620:fe::fe, 2620:fe::9 } }
  chain output { type filter hook output priority filter; policy drop;
    oif \"lo\" accept
    ct state established,related accept
    icmpv6 type { nd-neighbor-solicit, nd-neighbor-advert, nd-router-solicit } accept
    ip daddr @dns4 meta l4proto { tcp, udp } th dport 53 accept
    ip6 daddr @dns6 meta l4proto { tcp, udp } th dport 53 accept
    ip daddr @blocked4 drop
    ip6 daddr @blocked6 drop
    tcp dport { 80, 443 } ct state new accept
  }
  chain input { type filter hook input priority filter; policy drop;
    iif \"lo\" accept
    ct state established,related accept
    icmpv6 type { nd-neighbor-solicit, nd-neighbor-advert, nd-router-advert } accept
  }
}
";
    assert_eq!(ruleset().text(), want);
}

/// The text of the frozen blocks and resolvers is the arrays', element for
/// element.
#[test]
fn the_frozen_text_spells_the_frozen_blocks() {
    let read = |text: &str| -> Vec<Prefix> {
        text.split(", ")
            .map(|item| {
                let (addr, len) = item.split_once('/').unwrap();
                Prefix::new(addr.parse().unwrap(), len.parse().unwrap()).unwrap()
            })
            .collect()
    };
    assert_eq!(read(BLOCKED4_TEXT), blocked4().collect::<Vec<_>>());
    assert_eq!(read(BLOCKED6_TEXT), blocked6().collect::<Vec<_>>());
    let text = ruleset().text();
    assert!(text.contains("set dns4 { type ipv4_addr; elements = { 9.9.9.9, 149.112.112.112 } }"));
    assert_eq!(DNS4.map(|a| a.to_string()), ["9.9.9.9", "149.112.112.112"]);
    assert_eq!(DNS6.map(|a| a.to_string()), ["2620:fe::fe", "2620:fe::9"]);
}

#[test]
fn host_networks_inside_a_block_or_another_are_left_out_and_each_kept_once() {
    let kept: Vec<String> = ruleset()
        .host_prefixes()
        .map(|prefix| prefix.to_string())
        .collect();
    assert_eq!(
        kept,
        [
            "5.6.7.0/24",
            "31.4.5.6",
            "81.2.3.0/24",
            "2a01:e0a:1:2::/64",
            "2a01:e0a:1:3::/64"
        ]
    );
    let one = |i: u32| Prefix::host(IpAddr::V4(Ipv4Addr::from(0x5100_0000 + 2 * i)));
    let many = (0..=HOST_PREFIXES_MAX as u32).map(one);
    assert_eq!(Ruleset::new(many), Err(TableError::TooManyHostPrefixes));
    let enough = (0..HOST_PREFIXES_MAX as u32).map(one);
    assert!(Ruleset::new(enough).is_ok());
    // Addresses inside one network count once: the network.
    let inside = (0..=HOST_PREFIXES_MAX as u32)
        .map(one)
        .chain(Prefix::new(ip("81.0.0.0"), 16));
    let kept: Vec<Prefix> = Ruleset::new(inside).unwrap().host_prefixes().collect();
    assert_eq!(kept, [Prefix::new(ip("81.0.0.0"), 16).unwrap()]);
}

/// The floor's LAN: a global IPv6 address blocks its whole on-link /64, not
/// only itself (pasta copies the prefix into the namespace).
#[test]
fn a_global_v6_address_blocks_its_whole_64() {
    let table = ruleset_of(vec![address("2a01:e0a:1:2::5", 64)], vec![]);
    for inside in [
        "2a01:e0a:1:2::",
        "2a01:e0a:1:2::1",
        "2a01:e0a:1:2::5",
        "2a01:e0a:1:2:a8bb:ccff:fedd:eeff",
        "2a01:e0a:1:2:ffff:ffff:ffff:ffff",
    ] {
        assert!(table.drops(ip(inside)), "{inside}");
    }
    for outside in ["2a01:e0a:1:3::1", "2a01:e0a:1:1:ffff:ffff:ffff:ffff"] {
        assert!(!table.drops(ip(outside)), "{outside}");
    }
    assert!(table
        .text()
        .contains("fe80::/10, ff00::/8, 2a01:e0a:1:2::/64 }"));
    // The documentation prefix of the same shape: its /64 too (2001:db8::/32
    // is a frozen block, so nothing is added).
    let table = ruleset_of(vec![address("2001:db8:1:2::5", 64)], vec![]);
    for inside in ["2001:db8:1:2::1", "2001:db8:1:2:ffff:ffff:ffff:ffff"] {
        assert!(table.drops(ip(inside)), "{inside}");
    }
    assert_eq!(table.host_prefixes().count(), 0);
}

/// A public IPv4 LAN: the address's /24, whole.
#[test]
fn a_public_v4_address_blocks_its_whole_24() {
    let table = ruleset_of(vec![address("81.2.3.4", 24)], vec![]);
    for inside in ["81.2.3.0", "81.2.3.1", "81.2.3.254", "81.2.3.255"] {
        assert!(table.drops(ip(inside)), "{inside}");
    }
    for outside in ["81.2.2.255", "81.2.4.1"] {
        assert!(!table.drops(ip(outside)), "{outside}");
    }
}

/// A link-scope route and a gateway-less one are on-link; a gateway route
/// is not.
#[test]
fn a_link_route_is_blocked_and_a_gateway_route_is_not() {
    let table = ruleset_of(
        vec![],
        vec![
            route(Some(("5.6.7.0", 24)), RTN_UNICAST, RT_SCOPE_LINK, false),
            route(Some(("2a01:e0a:1:3::", 64)), RTN_UNICAST, 0, false),
            route(Some(("8.8.0.0", 16)), RTN_UNICAST, 0, true),
            route(Some(("2a02::", 16)), RTN_UNICAST, 0, true),
            route(Some(("62.0.0.0", 8)), 6, 0, false), // blackhole
        ],
    );
    assert!(table.drops(ip("5.6.7.200")));
    assert!(table.drops(ip("2a01:e0a:1:3::9")));
    assert!(!table.drops(ip("8.8.8.8")));
    assert!(!table.drops(ip("2a02::1")));
    assert!(!table.drops(ip("62.1.1.1")));
}

/// A default route, with or without a gateway, link scope or not, by no
/// destination or by `/0`, is never blocked.
#[test]
fn a_default_route_is_never_blocked() {
    let defaults = || {
        let mut out = Vec::new();
        for dst in [None, Some(("0.0.0.0", 0)), Some(("::", 0))] {
            for (scope, gateway) in [(0, true), (0, false), (RT_SCOPE_LINK, false)] {
                out.push(route(dst, RTN_UNICAST, scope, gateway));
            }
        }
        out
    };
    let host = HostDump {
        addrs: vec![],
        routes: defaults(),
    };
    assert_eq!(host_networks(&host), []);
    let table = Ruleset::of_host(&host).unwrap();
    assert_eq!(table.host_prefixes().count(), 0);
    for public in ["1.1.1.1", "81.2.3.4", "2606:4700::1111", "2a01:e0a:1:2::1"] {
        assert!(!table.drops(ip(public)), "{public}");
    }
}

/// An address `/0` adds itself alone, never its whole family; a `/0`
/// prefix given to the table refuses.
#[test]
fn a_zero_length_address_prefix_is_ignored_and_refused_as_a_prefix() {
    let host = HostDump {
        addrs: vec![address("81.2.3.4", 0), address("2a01:e0a:1:2::5", 0)],
        routes: vec![],
    };
    assert_eq!(
        host_networks(&host),
        [
            Prefix::host(ip("81.2.3.4")),
            Prefix::host(ip("81.2.3.4")),
            Prefix::host(ip("2a01:e0a:1:2::5")),
            Prefix::host(ip("2a01:e0a:1:2::5")),
        ]
    );
    let table = Ruleset::of_host(&host).unwrap();
    assert!(table.drops(ip("81.2.3.4")));
    assert!(!table.drops(ip("81.2.3.5")));
    assert!(!table.drops(ip("1.1.1.1")));
    assert!(!table.drops(ip("2a01:e0a:1:2::6")));
    for zero in ["0.0.0.0", "::"] {
        let whole = Prefix::new(ip(zero), 0).unwrap();
        assert_eq!(Ruleset::new([whole]), Err(TableError::WholeFamily));
    }
    assert_eq!(Prefix::network(ip("81.2.3.4"), 0), None);
}

#[test]
fn a_prefix_with_host_bits_set_is_refused() {
    // Outside this module the fields are private: each constructor masks
    // or refuses.
    assert_eq!(Prefix::new(ip("81.2.3.4"), 24), None);
    assert_eq!(Prefix::new(ip("2a01:e0a:1:2::5"), 64), None);
    assert_eq!(Prefix::new(ip("81.2.3.0"), 33), None);
    assert_eq!(
        Prefix::network(ip("81.2.3.4"), 24),
        Prefix::new(ip("81.2.3.0"), 24)
    );
    // A literal here can skip them: the table refuses it all the same.
    for (addr, len) in [("81.2.3.4", 24), ("2a01:e0a:1:2::5", 64), ("81.2.3.0", 33)] {
        let unmasked = Prefix {
            addr: ip(addr),
            len,
        };
        assert_eq!(
            Ruleset::new([Prefix::host(ip("31.4.5.6")), unmasked]),
            Err(TableError::NotMasked(unmasked.to_string()))
        );
    }
}

/// A host network around a frozen block keeps its parts outside it: no two
/// elements of a set overlap.
#[test]
fn a_host_network_around_a_frozen_block_keeps_its_parts_outside_it() {
    let table = ruleset_of(
        vec![],
        vec![route(
            Some(("192.0.0.0", 22)),
            RTN_UNICAST,
            RT_SCOPE_LINK,
            false,
        )],
    );
    let kept: Vec<String> = table.host_prefixes().map(|p| p.to_string()).collect();
    assert_eq!(kept, ["192.0.1.0/24", "192.0.3.0/24"]);
    for addr in ["192.0.0.1", "192.0.1.1", "192.0.2.1", "192.0.3.1"] {
        assert!(table.drops(ip(addr)), "{addr}");
    }
    let elements = table.elements4();
    for (at, one) in elements.iter().enumerate() {
        for other in &elements[at + 1..] {
            assert!(!one.covers(*other) && !other.covers(*one), "{one} {other}");
        }
    }
}

#[test]
fn the_reload_replaces_the_table_in_one_transaction() {
    let table = ruleset();
    assert_eq!(
        table.reload_text(),
        format!("delete table inet hyprnux_aurbuild\n{}", table.text())
    );
}

#[test]
fn a_prefix_has_no_host_bit_and_fits_its_family() {
    let v4 = |text: &str| text.parse::<IpAddr>().unwrap();
    assert!(Prefix::new(v4("10.0.0.0"), 8).is_some());
    assert!(Prefix::new(v4("10.0.0.1"), 8).is_none());
    assert!(Prefix::new(v4("10.0.0.1"), 32).is_some());
    assert!(Prefix::new(v4("10.0.0.1"), 33).is_none());
    assert!(Prefix::new(v4("0.0.0.0"), 0).is_some());
    assert!(Prefix::new(v4("fe80::"), 10).is_some());
    assert!(Prefix::new(v4("fe80::1"), 10).is_none());
    assert!(Prefix::new(v4("fe80::1"), 129).is_none());
    let block = Prefix::new(v4("172.16.0.0"), 12).unwrap();
    assert!(block.contains(v4("172.31.255.255")));
    assert!(!block.contains(v4("172.32.0.0")));
    assert!(!block.contains(v4("::ffff:172.16.0.1")));
}

/// A listing as nft 1.1 prints this table: `metainfo` first, handles,
/// interval sets sorted, a v4-mapped prefix in its dotted form, one host
/// address as a plain string.
pub(in crate::helper::aur) fn listing() -> Value {
    let prefix = |addr: &str, len: u8| json!({"prefix": {"addr": addr, "len": len}});
    let mut blocked4 = vec![
        prefix("0.0.0.0", 8),
        prefix("5.6.7.0", 24),
        prefix("10.0.0.0", 8),
        json!("31.4.5.6"),
        prefix("81.2.3.0", 24),
        prefix("100.64.0.0", 10),
        prefix("127.0.0.0", 8),
        prefix("169.254.0.0", 16),
        prefix("172.16.0.0", 12),
        prefix("192.0.0.0", 24),
        prefix("192.0.2.0", 24),
        prefix("192.168.0.0", 16),
        prefix("198.18.0.0", 15),
        prefix("198.51.100.0", 24),
        prefix("203.0.113.0", 24),
        prefix("224.0.0.0", 4),
        prefix("240.0.0.0", 4),
    ];
    blocked4.reverse();
    let blocked6 = vec![
        prefix("::", 127),
        prefix("::ffff:0.0.0.0", 96),
        prefix("64:ff9b::", 96),
        prefix("64:ff9b:1::", 48),
        prefix("100::", 64),
        prefix("2001:db8::", 32),
        prefix("2002::", 16),
        prefix("2a01:e0a:1:2::", 64),
        prefix("2a01:e0a:1:3::", 64),
        prefix("fc00::", 7),
        prefix("fe80::", 10),
        prefix("ff00::", 8),
    ];
    let set = |name: &str, kind: &str, interval: bool, elem: Vec<Value>, handle: u32| {
        let mut body = json!({"family": "inet", "name": name, "table": TABLE_NAME, "type": kind, "handle": handle, "elem": elem});
        if interval {
            body["flags"] = json!(["interval"]);
        }
        json!({"set": body})
    };
    let chain = |name: &str, handle: u32| json!({"chain": {"family": "inet", "table": TABLE_NAME, "name": name, "handle": handle, "type": "filter", "hook": name, "prio": 0, "policy": "drop"}});
    let mut items = vec![
        json!({"metainfo": {"version": "1.1.3", "release_name": "Commodore Bullmoose #4", "json_schema_version": 1}}),
        json!({"table": {"family": "inet", "name": TABLE_NAME, "handle": 7}}),
        set("blocked4", "ipv4_addr", true, blocked4, 1),
        set("blocked6", "ipv6_addr", true, blocked6, 2),
        set(
            "dns4",
            "ipv4_addr",
            false,
            vec![json!("9.9.9.9"), json!("149.112.112.112")],
            3,
        ),
        set(
            "dns6",
            "ipv6_addr",
            false,
            vec![json!("2620:fe::fe"), json!("2620:fe::9")],
            4,
        ),
        chain("output", 5),
    ];
    let mut handle = 10;
    for expr in output_rules() {
        items.push(json!({"rule": {"family": "inet", "table": TABLE_NAME, "chain": "output", "handle": handle, "expr": expr}}));
        handle += 1;
    }
    items.push(chain("input", 6));
    for expr in input_rules() {
        items.push(json!({"rule": {"family": "inet", "table": TABLE_NAME, "chain": "input", "handle": handle, "expr": expr}}));
        handle += 1;
    }
    json!({ "nftables": items })
}

fn check(value: &Value) -> Result<(), TableError> {
    ruleset().check_listing(&serde_json::to_vec(value).unwrap())
}

#[test]
fn the_listing_of_what_was_loaded_passes() {
    assert_eq!(check(&listing()), Ok(()));
}

fn items(value: &mut Value) -> &mut Vec<Value> {
    value["nftables"].as_array_mut().unwrap()
}

/// The index of the first item of `kind` whose body has `key` = `value`.
fn find(value: &Value, kind: &str, key: &str, wanted: &str) -> usize {
    value["nftables"]
        .as_array()
        .unwrap()
        .iter()
        .position(|item| item[kind][key] == json!(wanted))
        .unwrap()
}

#[test]
fn any_difference_in_the_listing_refuses() {
    type Change = fn(&mut Value);
    let changes: Vec<(&str, Change)> = vec![
        ("an element less", |v| {
            let i = find(v, "set", "name", "blocked4");
            v["nftables"][i]["set"]["elem"]
                .as_array_mut()
                .unwrap()
                .pop();
        }),
        ("an element more", |v| {
            let i = find(v, "set", "name", "dns4");
            v["nftables"][i]["set"]["elem"]
                .as_array_mut()
                .unwrap()
                .push(json!("1.1.1.1"));
        }),
        ("a host address missing", |v| {
            let i = find(v, "set", "name", "blocked4");
            v["nftables"][i]["set"]["elem"]
                .as_array_mut()
                .unwrap()
                .retain(|e| e != &json!("31.4.5.6"));
        }),
        ("a host network missing", |v| {
            let i = find(v, "set", "name", "blocked6");
            v["nftables"][i]["set"]["elem"]
                .as_array_mut()
                .unwrap()
                .retain(|e| e != &json!({"prefix": {"addr": "2a01:e0a:1:2::", "len": 64}}));
        }),
        ("a host network as its address", |v| {
            let i = find(v, "set", "name", "blocked4");
            for e in v["nftables"][i]["set"]["elem"].as_array_mut().unwrap() {
                if e == &json!({"prefix": {"addr": "81.2.3.0", "len": 24}}) {
                    *e = json!("81.2.3.4");
                }
            }
        }),
        ("a shorter prefix", |v| {
            let i = find(v, "set", "name", "blocked4");
            v["nftables"][i]["set"]["elem"][0] = json!({"prefix": {"addr": "240.0.0.0", "len": 5}});
        }),
        ("a range for a prefix", |v| {
            let i = find(v, "set", "name", "blocked4");
            v["nftables"][i]["set"]["elem"][0] = json!({"range": ["240.0.0.0", "255.255.255.255"]});
        }),
        ("no interval flag", |v| {
            let i = find(v, "set", "name", "blocked4");
            v["nftables"][i]["set"]
                .as_object_mut()
                .unwrap()
                .remove("flags");
        }),
        ("a set's other key", |v| {
            let i = find(v, "set", "name", "dns6");
            v["nftables"][i]["set"]["timeout"] = json!(1);
        }),
        ("a policy accept", |v| {
            let i = find(v, "chain", "name", "output");
            v["nftables"][i]["chain"]["policy"] = json!("accept");
        }),
        ("another priority", |v| {
            let i = find(v, "chain", "name", "input");
            v["nftables"][i]["chain"]["prio"] = json!(-1);
        }),
        ("another hook", |v| {
            let i = find(v, "chain", "name", "input");
            v["nftables"][i]["chain"]["hook"] = json!("forward");
        }),
        ("an extra chain", |v| {
            items(v).push(json!({"chain": {"family": "inet", "table": TABLE_NAME, "name": "postrouting", "handle": 99, "type": "nat", "hook": "postrouting", "prio": 100, "policy": "accept"}}));
        }),
        ("a rule less", |v| {
            let i = find(v, "rule", "chain", "input");
            items(v).remove(i);
        }),
        ("a rule more", |v| {
            items(v).push(json!({"rule": {"family": "inet", "table": TABLE_NAME, "chain": "output", "handle": 98, "expr": [{"accept": null}]}}));
        }),
        ("a counter in a rule", |v| {
            let i = find(v, "rule", "chain", "output");
            v["nftables"][i]["rule"]["expr"]
                .as_array_mut()
                .unwrap()
                .insert(0, json!({"counter": {"packets": 0, "bytes": 0}}));
        }),
        ("udp for tcp", |v| {
            let i = v["nftables"]
                .as_array()
                .unwrap()
                .iter()
                .rposition(|item| item["rule"]["chain"] == json!("output"))
                .unwrap();
            v["nftables"][i]["rule"]["expr"][0]["match"]["left"]["payload"]["protocol"] =
                json!("udp");
        }),
        ("the rules out of order", |v| {
            let first = find(v, "rule", "chain", "output");
            items(v).swap(first, first + 1);
        }),
        ("a rule's comment", |v| {
            let i = find(v, "rule", "chain", "output");
            v["nftables"][i]["rule"]["comment"] = json!("x");
        }),
        ("another table", |v| {
            items(v).push(json!({"table": {"family": "ip", "name": "nat", "handle": 1}}));
        }),
        ("the table twice", |v| {
            items(v).push(json!({"table": {"family": "inet", "name": TABLE_NAME, "handle": 8}}));
        }),
        ("no table", |v| {
            let i = v["nftables"]
                .as_array()
                .unwrap()
                .iter()
                .position(|item| item.get("table").is_some())
                .unwrap();
            items(v).remove(i);
        }),
        ("a set of another table", |v| {
            let i = find(v, "set", "name", "dns4");
            v["nftables"][i]["set"]["table"] = json!("other");
        }),
        ("a flowtable", |v| {
            items(v)
                .push(json!({"flowtable": {"family": "inet", "table": TABLE_NAME, "name": "f"}}));
        }),
        ("an item of two objects", |v| {
            items(v).push(json!({"metainfo": {}, "table": {}}));
        }),
        ("a top-level key more", |v| {
            v["extra"] = json!(1);
        }),
    ];
    for (what, change) in changes {
        let mut value = listing();
        change(&mut value);
        assert!(check(&value).is_err(), "{what} passed");
    }
}

#[test]
fn a_listing_that_is_not_json_or_too_long_refuses() {
    assert!(matches!(
        ruleset().check_listing(b"table inet hyprnux_aurbuild {"),
        Err(TableError::NotJson(_))
    ));
    assert!(matches!(
        ruleset().check_listing(b""),
        Err(TableError::NotJson(_))
    ));
    let long = vec![b' '; LISTING_MAX + 1];
    assert_eq!(
        ruleset().check_listing(&long),
        Err(TableError::ListingTooLarge)
    );
}
