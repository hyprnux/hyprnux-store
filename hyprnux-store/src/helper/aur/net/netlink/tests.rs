use super::*;

#[test]
fn this_namespace_dumps_with_its_loopback() {
    // Read-only: the test's own namespace, nothing changed.
    let dump = RouteSocket::open().unwrap().dump().unwrap();
    assert!(dump.links.iter().any(|link| link.name == "lo"), "{dump:?}");
    // Read-only too: its addresses and routes, each route with its reach.
    let host = RouteSocket::open().unwrap().host().unwrap();
    assert_eq!(host.addrs, dump.addrs);
    assert_eq!(host.routes.len(), dump.routes.len());
}

#[test]
fn every_socket_of_this_namespace_reads_its_one_cookie() {
    // Read-only, as above.
    let first = RouteSocket::open().unwrap().netns_cookie().unwrap();
    let second = RouteSocket::open().unwrap().netns_cookie().unwrap();
    assert_eq!(first, second);
    assert_eq!(NetnsCookie::new(0), None);
    assert_eq!(serde_json::to_string(&NetnsCookie::of(7)).unwrap(), "7");
    assert!(serde_json::from_str::<NetnsCookie>("0").is_err());
}

/// An attribute, padded.
fn attr(kind: u16, value: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&((4 + value.len()) as u16).to_ne_bytes());
    out.extend_from_slice(&kind.to_ne_bytes());
    out.extend_from_slice(value);
    while out.len() % 4 != 0 {
        out.push(0);
    }
    out
}

/// A message of a reply, padded.
fn message(kind: u16, seq: u32, body: &[u8]) -> Vec<u8> {
    let mut out = request(kind, 0x2, seq, body);
    // A reply has no request flag; the parser does not read flags.
    while !out.len().is_multiple_of(4) {
        out.push(0);
    }
    out
}

fn link(seq: u32, index: u32, name: &str, flags: u32) -> Vec<u8> {
    let mut body = ifinfomsg(index as i32, flags, 0).to_vec();
    let mut name = name.as_bytes().to_vec();
    name.push(0);
    body.extend(attr(IFLA_IFNAME, &name));
    message(RTM_NEWLINK, seq, &body)
}

fn addr(seq: u32, index: u32, ip: IpAddr, len: u8) -> Vec<u8> {
    let (family, bytes) = match ip {
        IpAddr::V4(v4) => (AF_INET, v4.octets().to_vec()),
        IpAddr::V6(v6) => (AF_INET6, v6.octets().to_vec()),
    };
    let mut body = vec![family, len, 0, 0];
    body.extend_from_slice(&index.to_ne_bytes());
    body.extend(attr(IFA_ADDRESS, &bytes));
    body.extend(attr(IFA_LOCAL, &bytes));
    message(RTM_NEWADDR, seq, &body)
}

fn route(seq: u32, dst: Option<(IpAddr, u8)>, oif: Option<u32>, table: u32) -> Vec<u8> {
    let family = match dst {
        Some((IpAddr::V6(_), _)) => AF_INET6,
        _ => AF_INET,
    };
    let mut body = vec![family, dst.map_or(0, |(_, len)| len), 0, 0, 254, 2, 0, 1];
    body.extend_from_slice(&0u32.to_ne_bytes());
    body.extend(attr(RTA_TABLE, &table.to_ne_bytes()));
    if let Some((ip, _)) = dst {
        let bytes = match ip {
            IpAddr::V4(v4) => v4.octets().to_vec(),
            IpAddr::V6(v6) => v6.octets().to_vec(),
        };
        body.extend(attr(RTA_DST, &bytes));
    }
    if let Some(oif) = oif {
        body.extend(attr(RTA_OIF, &oif.to_ne_bytes()));
    }
    message(RTM_NEWROUTE, seq, &body)
}

fn done(seq: u32) -> Vec<u8> {
    message(NLMSG_DONE, seq, &0u32.to_ne_bytes())
}

fn error(seq: u32, code: i32) -> Vec<u8> {
    let mut body = code.to_ne_bytes().to_vec();
    body.extend(request(RTM_NEWLINK, 0, seq, &[0u8; 16]));
    message(NLMSG_ERROR, seq, &body)
}

fn ip(text: &str) -> IpAddr {
    text.parse().unwrap()
}

/// What a fresh namespace with `lo` up holds.
fn lo_only() -> Dump {
    let messages = |bytes: Vec<u8>| read_datagram(&bytes, 7).unwrap().messages;
    let links = messages([link(7, 1, "lo", IFF_UP | 0x8), done(7)].concat());
    let addrs = messages(
        [
            addr(7, 1, ip("127.0.0.1"), 8),
            addr(7, 1, ip("::1"), 128),
            done(7),
        ]
        .concat(),
    );
    let routes = messages(
        [
            route(7, Some((ip("127.0.0.0"), 8)), Some(1), 255),
            route(7, Some((ip("127.0.0.1"), 32)), Some(1), 255),
            route(7, Some((ip("127.255.255.255"), 32)), Some(1), 255),
            route(7, Some((ip("::1"), 128)), Some(1), 254),
            route(7, Some((ip("::1"), 128)), Some(1), 255),
            route(7, Some((ip("ff00::"), 8)), Some(1), 255),
            done(7),
        ]
        .concat(),
    );
    Dump {
        links: links
            .iter()
            .map(read_link)
            .collect::<Result<_, _>>()
            .unwrap(),
        addrs: addrs
            .iter()
            .map(read_addr)
            .collect::<Result<_, _>>()
            .unwrap(),
        routes: routes
            .iter()
            .map(read_route)
            .collect::<Result<_, _>>()
            .unwrap(),
    }
}

#[test]
fn a_dump_reads_into_links_addresses_and_routes() {
    let dump = lo_only();
    assert_eq!(
        dump.links,
        [Link {
            index: 1,
            name: "lo".into(),
            flags: IFF_UP | 0x8
        }]
    );
    assert_eq!(dump.addrs[0].local, Some(ip("127.0.0.1")));
    assert_eq!(dump.addrs[1].address, Some(ip("::1")));
    assert_eq!(dump.routes[0].dst, Some((ip("127.0.0.0"), 8)));
    assert_eq!(dump.routes[0].oifs, [1]);
    assert_eq!(dump.routes[0].table, 255);
    assert_eq!(dump.addrs[0].prefix_len, 8);
    assert_eq!(dump.addrs[1].prefix_len, 128);
}

/// A route of `kind` and `scope` to `dst`, with `gateway` (`RTA_GATEWAY`
/// or `RTA_VIA`) when given.
fn reach_route(dst: (IpAddr, u8), kind: u8, scope: u8, gateway: Option<u16>) -> Message {
    let (family, bytes) = match dst.0 {
        IpAddr::V4(v4) => (AF_INET, v4.octets().to_vec()),
        IpAddr::V6(v6) => (AF_INET6, v6.octets().to_vec()),
    };
    let mut body = vec![family, dst.1, 0, 0, 254, 2, scope, kind, 0, 0, 0, 0];
    body.extend(attr(RTA_DST, &bytes));
    body.extend(attr(RTA_OIF, &2u32.to_ne_bytes()));
    if let Some(attribute) = gateway {
        body.extend(attr(attribute, &bytes));
    }
    read_datagram(&message(RTM_NEWROUTE, 1, &body), 1)
        .unwrap()
        .messages
        .remove(0)
}

#[test]
fn a_route_reads_its_scope_and_gateway() {
    let net = (ip("81.2.3.0"), 24);
    let (route, reach) =
        read_route_reach(&reach_route(net, RTN_UNICAST, RT_SCOPE_LINK, None)).unwrap();
    assert_eq!(route.dst, Some(net));
    assert_eq!(route.kind, RTN_UNICAST);
    assert_eq!(
        reach,
        Reach {
            scope: RT_SCOPE_LINK,
            gateway: false
        }
    );
    for attribute in [RTA_GATEWAY, RTA_VIA] {
        let (_, reach) =
            read_route_reach(&reach_route(net, RTN_UNICAST, 0, Some(attribute))).unwrap();
        assert_eq!(
            reach,
            Reach {
                scope: 0,
                gateway: true
            }
        );
    }
    // read_route reads the same route.
    let message = reach_route(net, RTN_UNICAST, 0, Some(RTA_GATEWAY));
    assert_eq!(
        read_route(&message).unwrap(),
        read_route_reach(&message).unwrap().0
    );
}

#[test]
fn a_multipath_hop_with_a_gateway_gives_the_route_a_gateway() {
    let hop = |index: u32, gateway: bool| {
        let gw = if gateway {
            attr(RTA_GATEWAY, &[10, 0, 0, 1])
        } else {
            Vec::new()
        };
        let mut out = ((8 + gw.len()) as u16).to_ne_bytes().to_vec();
        out.extend_from_slice(&[0, 0]);
        out.extend_from_slice(&index.to_ne_bytes());
        out.extend(gw);
        out
    };
    for (hops, gateway) in [
        ([hop(1, false), hop(4, false)].concat(), false),
        ([hop(1, false), hop(4, true)].concat(), true),
    ] {
        let mut body = vec![AF_INET, 0, 0, 0, 254, 2, 0, 1, 0, 0, 0, 0];
        body.extend(attr(RTA_MULTIPATH, &hops));
        let bytes = message(RTM_NEWROUTE, 1, &body);
        let read = read_datagram(&bytes, 1).unwrap();
        let (route, reach) = read_route_reach(&read.messages[0]).unwrap();
        assert_eq!(route.oifs, [1, 4]);
        assert_eq!(reach.gateway, gateway);
    }
    // A hop's attribute past the hop refuses.
    let mut hops = 12u16.to_ne_bytes().to_vec();
    hops.extend_from_slice(&[0, 0]);
    hops.extend_from_slice(&1u32.to_ne_bytes());
    hops.extend_from_slice(&8u16.to_ne_bytes());
    hops.extend_from_slice(&RTA_GATEWAY.to_ne_bytes());
    let mut body = vec![AF_INET, 0, 0, 0, 254, 2, 0, 1, 0, 0, 0, 0];
    body.extend(attr(RTA_MULTIPATH, &hops));
    let read = read_datagram(&message(RTM_NEWROUTE, 1, &body), 1).unwrap();
    assert!(read_route_reach(&read.messages[0]).is_err());
}

#[test]
fn a_namespace_with_lo_alone_passes() {
    assert_eq!(check_lo_only(&lo_only()), Ok(()));
}

#[test]
fn anything_beside_lo_refuses() {
    let mut extra = lo_only();
    extra.links.push(Link {
        index: 2,
        name: "tap0".into(),
        flags: IFF_UP,
    });
    assert_eq!(check_lo_only(&extra), Err(NotLoOnly::Links(2)));

    let mut none = lo_only();
    none.links.clear();
    assert_eq!(check_lo_only(&none), Err(NotLoOnly::Links(0)));

    let mut renamed = lo_only();
    renamed.links[0].name = "eth0".into();
    assert_eq!(check_lo_only(&renamed), Err(NotLoOnly::NoLo));

    let mut address = lo_only();
    address.addrs[0].index = 2;
    assert_eq!(check_lo_only(&address), Err(NotLoOnly::Address(2)));

    let with = |route: Route| {
        let mut dump = lo_only();
        dump.routes.push(route);
        check_lo_only(&dump)
    };
    let base = Route {
        family: AF_INET,
        kind: 1,
        table: 254,
        dst: None,
        oifs: vec![1],
    };
    // A default route, even through lo.
    assert_eq!(with(base.clone()), Err(NotLoOnly::Route));
    // A public destination through lo.
    assert_eq!(
        with(Route {
            dst: Some((ip("1.1.1.0"), 24)),
            ..base.clone()
        }),
        Err(NotLoOnly::Route)
    );
    // A loopback destination through another link.
    assert_eq!(
        with(Route {
            dst: Some((ip("127.0.0.0"), 8)),
            oifs: vec![2],
            ..base.clone()
        }),
        Err(NotLoOnly::Route)
    );
    // No output interface (unreachable).
    assert_eq!(
        with(Route {
            dst: Some((ip("127.0.0.0"), 8)),
            oifs: vec![],
            ..base.clone()
        }),
        Err(NotLoOnly::Route)
    );
    // A multipath route with one hop elsewhere.
    assert_eq!(
        with(Route {
            dst: Some((ip("127.0.0.0"), 8)),
            oifs: vec![1, 3],
            ..base
        }),
        Err(NotLoOnly::Route)
    );
}

#[test]
fn a_default_route_from_a_dump_refuses() {
    let bytes = [route(3, None, Some(1), 254), done(3)].concat();
    let routes = read_datagram(&bytes, 3).unwrap().messages;
    let mut dump = lo_only();
    dump.routes.push(read_route(&routes[0]).unwrap());
    assert_eq!(check_lo_only(&dump), Err(NotLoOnly::Route));
}

#[test]
fn a_multipath_route_reads_each_hop() {
    let mut hops = Vec::new();
    for index in [1u32, 4] {
        hops.extend_from_slice(&8u16.to_ne_bytes());
        hops.extend_from_slice(&[0, 0]);
        hops.extend_from_slice(&index.to_ne_bytes());
    }
    let mut body = vec![AF_INET, 0, 0, 0, 254, 2, 0, 1, 0, 0, 0, 0];
    body.extend(attr(RTA_MULTIPATH, &hops));
    let bytes = message(RTM_NEWROUTE, 1, &body);
    let read = read_datagram(&bytes, 1).unwrap();
    assert_eq!(read_route(&read.messages[0]).unwrap().oifs, [1, 4]);
}

#[test]
fn replies_are_read_strictly() {
    // Another request's sequence.
    assert!(read_datagram(&done(8), 7).is_err());
    // A length past the datagram.
    let mut long = done(7);
    long[0..4].copy_from_slice(&64u32.to_ne_bytes());
    assert!(read_datagram(&long, 7).is_err());
    // A length below the header.
    let mut short = done(7);
    short[0..4].copy_from_slice(&8u32.to_ne_bytes());
    assert!(read_datagram(&short, 7).is_err());
    // Bytes after the end.
    assert!(read_datagram(&[done(7), link(7, 1, "lo", 1)].concat(), 7).is_err());
    // An error.
    assert_eq!(
        read_datagram(&error(7, -1), 7).unwrap_err(),
        NetlinkError::Kernel(1)
    );
    // An acknowledgment ends the reply.
    let ack = read_datagram(&error(7, 0), 7).unwrap();
    assert!(ack.done && ack.messages.is_empty());
    // A dump without its end yet.
    let part = read_datagram(&link(7, 1, "lo", 1), 7).unwrap();
    assert!(!part.done);
}

#[test]
fn messages_are_read_strictly() {
    let one = |bytes: Vec<u8>| read_datagram(&bytes, 1).unwrap().messages.remove(0);
    // A link without a name, with an overlong one, with a NUL inside.
    let nameless = one(message(RTM_NEWLINK, 1, &ifinfomsg(1, 0, 0)));
    assert!(read_link(&nameless).is_err());
    assert!(read_link(&one(link(1, 1, "a-very-long-name0", 0))).is_err());
    let mut body = ifinfomsg(1, 0, 0).to_vec();
    body.extend(attr(IFLA_IFNAME, b"l\0o\0"));
    assert!(read_link(&one(message(RTM_NEWLINK, 1, &body))).is_err());
    // An attribute past its message.
    let mut body = ifinfomsg(1, 0, 0).to_vec();
    body.extend_from_slice(&40u16.to_ne_bytes());
    body.extend_from_slice(&IFLA_IFNAME.to_ne_bytes());
    assert!(read_link(&one(message(RTM_NEWLINK, 1, &body))).is_err());
    // An address of the wrong length for its family.
    let mut body = vec![AF_INET, 8, 0, 0];
    body.extend_from_slice(&1u32.to_ne_bytes());
    body.extend(attr(IFA_ADDRESS, &[0u8; 16]));
    assert!(read_addr(&one(message(RTM_NEWADDR, 1, &body))).is_err());
    // A message of another kind.
    assert!(read_route(&one(link(1, 1, "lo", 0))).is_err());
    assert!(read_addr(&one(link(1, 1, "lo", 0))).is_err());
    // A short route.
    assert!(read_route(&one(message(RTM_NEWROUTE, 1, &[0u8; 8]))).is_err());
}

#[test]
fn the_requests_are_frozen() {
    let dump = dump_request(RTM_GETLINK, 5);
    assert_eq!(dump.len(), 32);
    assert_eq!(u32_at(&dump, 0), Some(32));
    assert_eq!(u16_at(&dump, 4), Some(RTM_GETLINK));
    assert_eq!(u16_at(&dump, 6), Some(NLM_F_REQUEST | NLM_F_DUMP));
    assert_eq!(u32_at(&dump, 8), Some(5));
    assert_eq!(dump_request(RTM_GETADDR, 1).len(), 24);
    assert_eq!(dump_request(RTM_GETROUTE, 1).len(), 28);
    let up = request(RTM_NEWLINK, NLM_F_ACK, 2, &ifinfomsg(1, IFF_UP, IFF_UP));
    assert_eq!(u16_at(&up, 6), Some(NLM_F_REQUEST | NLM_F_ACK));
    assert_eq!(u32_at(&up, 16 + 4), Some(1));
    assert_eq!(u32_at(&up, 16 + 8), Some(IFF_UP));
    assert_eq!(u32_at(&up, 16 + 12), Some(IFF_UP));
}

/// What pasta's `--config-net` leaves: `lo`, and a copy of the host's
/// link, up, with the host's address and a default route through it.
fn linked() -> Dump {
    let mut dump = lo_only();
    dump.links.push(Link {
        index: 2,
        name: "enp1s0".into(),
        flags: IFF_UP,
    });
    dump.addrs.push(Addr {
        family: AF_INET,
        prefix_len: 24,
        index: 2,
        address: Some(ip("192.168.1.20")),
        local: Some(ip("192.168.1.20")),
    });
    dump.routes.push(Route {
        family: AF_INET,
        kind: RTN_UNICAST,
        table: 254,
        dst: None,
        oifs: vec![2],
    });
    dump
}

#[test]
fn pasta_s_link_is_ready_with_an_up_link_an_address_and_a_default_route() {
    assert!(link_ready(&linked()));
    // IPv6 alone is enough.
    let mut v6 = linked();
    v6.addrs[2] = Addr {
        family: AF_INET6,
        prefix_len: 64,
        index: 2,
        address: Some(ip("2a01:e0a::20")),
        local: None,
    };
    v6.routes.last_mut().unwrap().family = AF_INET6;
    v6.routes.last_mut().unwrap().dst = Some((ip("::"), 0));
    assert!(link_ready(&v6));
}

#[test]
fn pasta_s_link_is_not_ready_before_it_is_whole() {
    assert!(!link_ready(&lo_only()));
    let at = |change: fn(&mut Dump)| {
        let mut dump = linked();
        change(&mut dump);
        link_ready(&dump)
    };
    // Down.
    assert!(!at(|dump| dump.links[1].flags = 0));
    // `lo` is never pasta's link.
    assert!(!at(|dump| dump.links[1].name = "lo".into()));
    // No address, or a link-local one only, or on another link.
    assert!(!at(|dump| {
        dump.addrs.pop();
    }));
    assert!(!at(|dump| {
        let local = ip("169.254.3.4");
        dump.addrs[2].address = Some(local);
        dump.addrs[2].local = Some(local);
    }));
    assert!(!at(|dump| {
        let local = ip("fe80::1");
        dump.addrs[2].family = AF_INET6;
        dump.addrs[2].address = Some(local);
        dump.addrs[2].local = Some(local);
        dump.routes.last_mut().unwrap().family = AF_INET6;
    }));
    assert!(!at(|dump| dump.addrs[2].index = 1));
    // No default route, one through another link, or of the other family.
    assert!(!at(|dump| {
        dump.routes.pop();
    }));
    assert!(!at(
        |dump| dump.routes.last_mut().unwrap().dst = Some((ip("192.168.1.0"), 24))
    ));
    assert!(!at(|dump| dump.routes.last_mut().unwrap().oifs = vec![1]));
    assert!(!at(|dump| dump.routes.last_mut().unwrap().family = AF_INET6));
    assert!(!at(|dump| dump.routes.last_mut().unwrap().kind = 7));
}

/// The event socket opens in this namespace and empties at once: nothing
/// is queued.
#[test]
fn an_event_socket_opens_and_drains() {
    let mut events = EventSocket::open().unwrap();
    events.drain().unwrap();
}
