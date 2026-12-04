//! rtnetlink, for the namespace checks only (`docs/privileged-helper.md`
//! section 9.5): dumps of a namespace's links, addresses and routes, and
//! `lo` brought up. One `NETLINK_ROUTE` socket of the calling thread's
//! network namespace; no IP socket is ever opened.
//!
//! The messages are encoded and read here, by hand and strictly: a dump is
//! at most [`DUMP_MESSAGES_MAX`] messages and [`DUMP_BYTES_MAX`] bytes, a
//! message or an attribute that does not fit its length refuses, and an
//! error or a sequence number not the request's refuses.
//!
//! [`check_lo_only`] is the rule both the cut and the stage program hold a
//! namespace to (MUST h): exactly one link, `lo`; every address on it;
//! every route out through it.
//!
//! A namespace is told apart by its [`NetnsCookie`], read on the socket.
//!
//! [`RouteSocket::host`] reads the host's addresses and routes, each route
//! with its [`Reach`], for the egress table's on-link prefixes.
//!
//! [`link_ready`] is the rule pasta's link is held to before any container
//! joins its namespace; [`EventSocket`] wakes its bounded wait
//! on each change of the namespace's links, addresses or routes.

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::num::NonZeroU64;
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::time::Duration;

use rustix::net::netlink::SocketAddrNetlink;
use rustix::net::{AddressFamily, RecvFlags, SendFlags, SocketFlags, SocketType};

/// `nlmsghdr`'s size.
const HEADER_LEN: usize = 16;
/// `nlmsghdr.nlmsg_type` values.
const NLMSG_NOOP: u16 = 1;
const NLMSG_ERROR: u16 = 2;
const NLMSG_DONE: u16 = 3;
pub const RTM_NEWLINK: u16 = 16;
pub const RTM_GETLINK: u16 = 18;
pub const RTM_NEWADDR: u16 = 20;
pub const RTM_GETADDR: u16 = 22;
pub const RTM_NEWROUTE: u16 = 24;
pub const RTM_GETROUTE: u16 = 26;
/// `nlmsghdr.nlmsg_flags` values.
const NLM_F_REQUEST: u16 = 0x1;
const NLM_F_ACK: u16 = 0x4;
const NLM_F_DUMP: u16 = 0x300;
/// Attribute types.
const IFLA_IFNAME: u16 = 3;
const IFA_ADDRESS: u16 = 1;
const IFA_LOCAL: u16 = 2;
const RTA_DST: u16 = 1;
const RTA_OIF: u16 = 4;
const RTA_GATEWAY: u16 = 5;
const RTA_MULTIPATH: u16 = 9;
const RTA_TABLE: u16 = 15;
const RTA_VIA: u16 = 18;
/// `rtmsg.rtm_type` values: delivered on a link, no gateway needed.
pub const RTN_UNICAST: u8 = 1;
pub const RTN_LOCAL: u8 = 2;
pub const RTN_BROADCAST: u8 = 3;
pub const RTN_ANYCAST: u8 = 4;
/// `rtmsg.rtm_scope`: a destination on the link itself.
pub const RT_SCOPE_LINK: u8 = 253;
/// `IFF_UP`.
pub const IFF_UP: u32 = 0x1;
/// `AF_UNSPEC`, `AF_INET`, `AF_INET6`.
const AF_UNSPEC: u8 = 0;
const AF_INET: u8 = 2;
const AF_INET6: u8 = 10;

/// rtnetlink's multicast groups (`RTMGRP_*`): links, IPv4 and IPv6
/// addresses and routes.
const RTMGRP_LINK: u32 = 0x1;
const RTMGRP_IPV4_IFADDR: u32 = 0x10;
const RTMGRP_IPV4_ROUTE: u32 = 0x40;
const RTMGRP_IPV6_IFADDR: u32 = 0x100;
const RTMGRP_IPV6_ROUTE: u32 = 0x400;
/// The most datagrams one [`EventSocket::drain`] reads.
const DRAIN_MAX: usize = 256;

/// The most messages one dump may hold.
pub const DUMP_MESSAGES_MAX: usize = 4096;
/// The most bytes one dump may hold.
pub const DUMP_BYTES_MAX: usize = 4 << 20;
/// One read of the socket.
const RECV_BUFFER: usize = 64 * 1024;
/// How long one read may wait.
const RECV_TIMEOUT: Duration = Duration::from_secs(10);
/// The longest interface name (`IFNAMSIZ` − 1).
const IFNAME_MAX: usize = 15;

/// A network namespace's identity: its cookie (`SO_NETNS_COOKIE`), which
/// the kernel gives each namespace once and never again. Never its nsfs
/// inode: a dead namespace's inode number goes back to a pool that hands
/// out the lowest free one, so a fresh namespace can carry a dead one's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(transparent)]
pub struct NetnsCookie(NonZeroU64);

impl NetnsCookie {
    /// `None` for 0, which the kernel never gives.
    pub const fn new(raw: u64) -> Option<Self> {
        match NonZeroU64::new(raw) {
            Some(raw) => Some(Self(raw)),
            None => None,
        }
    }
}

#[cfg(test)]
impl NetnsCookie {
    /// A test's cookie, by number (not 0).
    pub const fn of(raw: u64) -> Self {
        match Self::new(raw) {
            Some(cookie) => cookie,
            None => panic!("no cookie is 0"),
        }
    }
}

impl fmt::Display for NetnsCookie {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "cookie {}", self.0)
    }
}

/// What rtnetlink said, or did not.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NetlinkError {
    #[error("the netlink socket: {0}")]
    Io(String),
    #[error("a malformed netlink message: {0}")]
    Malformed(&'static str),
    #[error("the kernel refused: error {0}")]
    Kernel(i32),
    #[error("the dump is over its bounds")]
    TooLarge,
}

/// A link of a dump.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    pub index: u32,
    pub name: String,
    pub flags: u32,
}

/// An address of a dump: `IFA_ADDRESS` and `IFA_LOCAL` when present.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Addr {
    pub family: u8,
    pub prefix_len: u8,
    pub index: u32,
    pub address: Option<IpAddr>,
    pub local: Option<IpAddr>,
}

/// A route of a dump: its output interfaces (`RTA_OIF`, or each next hop's
/// of `RTA_MULTIPATH`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Route {
    pub family: u8,
    pub kind: u8,
    pub table: u32,
    pub dst: Option<(IpAddr, u8)>,
    pub oifs: Vec<u32>,
}

/// How a route reaches its destination: its scope (`rtm_scope`), and
/// whether a next hop names a gateway (`RTA_GATEWAY` or `RTA_VIA`, the
/// route's own or one of its `RTA_MULTIPATH` hops').
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reach {
    pub scope: u8,
    pub gateway: bool,
}

/// One namespace's links, addresses and routes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Dump {
    pub links: Vec<Link>,
    pub addrs: Vec<Addr>,
    pub routes: Vec<Route>,
}

/// The host's addresses, with their prefix lengths, and its routes, each
/// with its [`Reach`]: what the egress table blocks besides its frozen
/// blocks.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HostDump {
    pub addrs: Vec<Addr>,
    pub routes: Vec<(Route, Reach)>,
}

/// Why a namespace is not `lo` only.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NotLoOnly {
    #[error("no link lo")]
    NoLo,
    #[error("{0} links, not one")]
    Links(usize),
    #[error("an address on link {0}")]
    Address(u32),
    #[error("a route not through lo")]
    Route,
}

/// MUST h: exactly one link, `lo`; every address on it; every route has an
/// output interface, every one `lo`, and a loopback destination
/// ([`loopback_destination`]). A route with no output interface (an
/// unreachable one) or no destination (a default route) refuses: the
/// safer reading of "no route except loopback".
pub fn check_lo_only(dump: &Dump) -> Result<(), NotLoOnly> {
    let [lo] = dump.links.as_slice() else {
        return Err(NotLoOnly::Links(dump.links.len()));
    };
    if lo.name != "lo" {
        return Err(NotLoOnly::NoLo);
    }
    if let Some(addr) = dump.addrs.iter().find(|addr| addr.index != lo.index) {
        return Err(NotLoOnly::Address(addr.index));
    }
    let through_lo =
        |route: &Route| !route.oifs.is_empty() && route.oifs.iter().all(|&oif| oif == lo.index);
    if dump
        .routes
        .iter()
        .any(|route| !through_lo(route) || !route.dst.is_some_and(loopback_destination))
    {
        return Err(NotLoOnly::Route);
    }
    Ok(())
}

/// pasta's link is up: a link other than `lo`, up, with an
/// address on it that is not link-local, and a unicast default route out
/// through it, of that address's family. Either family is enough.
pub fn link_ready(dump: &Dump) -> bool {
    let usable = |ip: IpAddr| match ip {
        IpAddr::V4(v4) => !v4.is_loopback() && !v4.is_link_local() && !v4.is_unspecified(),
        IpAddr::V6(v6) => {
            !v6.is_loopback() && !v6.is_unspecified() && (v6.segments()[0] & 0xffc0) != 0xfe80
        }
    };
    dump.links
        .iter()
        .filter(|link| link.name != "lo" && link.flags & IFF_UP != 0)
        .any(|link| {
            [AF_INET, AF_INET6].into_iter().any(|family| {
                let addressed = dump.addrs.iter().any(|addr| {
                    addr.family == family
                        && addr.index == link.index
                        && addr.local.or(addr.address).is_some_and(usable)
                });
                let routed = dump.routes.iter().any(|route| {
                    route.family == family
                        && route.kind == RTN_UNICAST
                        && route.dst.is_none_or(|(_, len)| len == 0)
                        && route.oifs.contains(&link.index)
                });
                addressed && routed
            })
        })
}

/// The destinations the kernel routes on `lo` by itself: inside
/// `127.0.0.0/8`, `::1/128`, or IPv6 multicast (`ff00::/8`, which never
/// leaves through `lo`).
pub fn loopback_destination((addr, len): (IpAddr, u8)) -> bool {
    match addr {
        IpAddr::V4(v4) => len >= 8 && v4.octets()[0] == 127,
        IpAddr::V6(v6) => {
            (v6 == Ipv6Addr::LOCALHOST && len == 128) || (len >= 8 && v6.octets()[0] == 0xff)
        }
    }
}

/// A request: header then body.
pub fn request(kind: u16, flags: u16, seq: u32, body: &[u8]) -> Vec<u8> {
    let len = HEADER_LEN + body.len();
    let mut out = Vec::with_capacity(len);
    out.extend_from_slice(&(len as u32).to_ne_bytes());
    out.extend_from_slice(&kind.to_ne_bytes());
    out.extend_from_slice(&(flags | NLM_F_REQUEST).to_ne_bytes());
    out.extend_from_slice(&seq.to_ne_bytes());
    out.extend_from_slice(&0u32.to_ne_bytes());
    out.extend_from_slice(body);
    out
}

/// `ifinfomsg` with `family`, `index`, `flags` and `change`.
pub fn ifinfomsg(index: i32, flags: u32, change: u32) -> [u8; 16] {
    let mut out = [0u8; 16];
    out[0] = AF_UNSPEC;
    out[4..8].copy_from_slice(&index.to_ne_bytes());
    out[8..12].copy_from_slice(&flags.to_ne_bytes());
    out[12..16].copy_from_slice(&change.to_ne_bytes());
    out
}

/// The dump requests, all families.
pub fn dump_request(kind: u16, seq: u32) -> Vec<u8> {
    let body: &[u8] = match kind {
        RTM_GETLINK => &[0u8; 16],
        RTM_GETADDR => &[0u8; 8],
        _ => &[0u8; 12],
    };
    request(kind, NLM_F_DUMP, seq, body)
}

fn u16_at(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_ne_bytes(bytes.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_ne_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

const fn align4(len: usize) -> usize {
    (len + 3) & !3
}

/// One message: its type and body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub kind: u16,
    pub body: Vec<u8>,
}

/// What one datagram held: messages, then whether the reply ended
/// (`NLMSG_DONE`, or the acknowledgment of a non-dump request).
#[derive(Debug, Default)]
pub struct Read {
    pub messages: Vec<Message>,
    pub done: bool,
}

/// Reads one datagram of replies to request `seq`. `NLMSG_ERROR` with 0
/// is an acknowledgment and ends the reply; another error refuses.
pub fn read_datagram(bytes: &[u8], seq: u32) -> Result<Read, NetlinkError> {
    let mut read = Read::default();
    let mut at = 0;
    while at < bytes.len() {
        let len = u32_at(bytes, at).ok_or(NetlinkError::Malformed("a short header"))? as usize;
        let kind = u16_at(bytes, at + 4).ok_or(NetlinkError::Malformed("a short header"))?;
        let got = u32_at(bytes, at + 8).ok_or(NetlinkError::Malformed("a short header"))?;
        if len < HEADER_LEN || at + len > bytes.len() {
            return Err(NetlinkError::Malformed("a message length"));
        }
        if got != seq {
            return Err(NetlinkError::Malformed("another request's sequence"));
        }
        let body = &bytes[at + HEADER_LEN..at + len];
        match kind {
            NLMSG_NOOP => {}
            NLMSG_DONE => {
                read.done = true;
            }
            NLMSG_ERROR => {
                let code = u32_at(body, 0).ok_or(NetlinkError::Malformed("a short error"))? as i32;
                if code != 0 {
                    return Err(NetlinkError::Kernel(-code));
                }
                read.done = true;
            }
            _ => read.messages.push(Message {
                kind,
                body: body.to_vec(),
            }),
        }
        if read.done && at + align4(len) < bytes.len() {
            return Err(NetlinkError::Malformed("bytes after the end of the reply"));
        }
        at += align4(len);
    }
    Ok(read)
}

/// The attributes after a fixed header of `skip` bytes.
fn attributes(body: &[u8], skip: usize) -> Result<Vec<(u16, &[u8])>, NetlinkError> {
    let mut out = Vec::new();
    let mut at = skip;
    if body.len() < skip {
        return Err(NetlinkError::Malformed("a short message"));
    }
    while at < body.len() {
        let len = u16_at(body, at).ok_or(NetlinkError::Malformed("a short attribute"))? as usize;
        let kind = u16_at(body, at + 2).ok_or(NetlinkError::Malformed("a short attribute"))?;
        if len < 4 || at + len > body.len() {
            return Err(NetlinkError::Malformed("an attribute length"));
        }
        // The nested and byte-order flags are not part of the type.
        out.push((kind & 0x3fff, &body[at + 4..at + len]));
        at += align4(len);
    }
    Ok(out)
}

fn ip_of(family: u8, bytes: &[u8]) -> Result<IpAddr, NetlinkError> {
    match (family, bytes.len()) {
        (AF_INET, 4) => Ok(IpAddr::V4(Ipv4Addr::new(
            bytes[0], bytes[1], bytes[2], bytes[3],
        ))),
        (AF_INET6, 16) => {
            let octets: [u8; 16] = bytes
                .try_into()
                .map_err(|_| NetlinkError::Malformed("an address"))?;
            Ok(IpAddr::V6(Ipv6Addr::from(octets)))
        }
        _ => Err(NetlinkError::Malformed("an address of another length")),
    }
}

/// An `RTM_NEWLINK` message.
pub fn read_link(message: &Message) -> Result<Link, NetlinkError> {
    if message.kind != RTM_NEWLINK {
        return Err(NetlinkError::Malformed("not a link"));
    }
    let body = &message.body;
    let index = u32_at(body, 4).ok_or(NetlinkError::Malformed("a short link"))?;
    let flags = u32_at(body, 8).ok_or(NetlinkError::Malformed("a short link"))?;
    let mut name = None;
    for (kind, value) in attributes(body, 16)? {
        if kind == IFLA_IFNAME {
            let text = value.strip_suffix(&[0]).unwrap_or(value);
            if text.is_empty() || text.len() > IFNAME_MAX || text.contains(&0) {
                return Err(NetlinkError::Malformed("an interface name"));
            }
            name = Some(String::from_utf8_lossy(text).into_owned());
        }
    }
    Ok(Link {
        index,
        name: name.ok_or(NetlinkError::Malformed("a link without its name"))?,
        flags,
    })
}

/// An `RTM_NEWADDR` message.
pub fn read_addr(message: &Message) -> Result<Addr, NetlinkError> {
    if message.kind != RTM_NEWADDR {
        return Err(NetlinkError::Malformed("not an address"));
    }
    let body = &message.body;
    let family = *body
        .first()
        .ok_or(NetlinkError::Malformed("a short address"))?;
    let prefix_len = *body
        .get(1)
        .ok_or(NetlinkError::Malformed("a short address"))?;
    let index = u32_at(body, 4).ok_or(NetlinkError::Malformed("a short address"))?;
    let mut addr = Addr {
        family,
        prefix_len,
        index,
        address: None,
        local: None,
    };
    for (kind, value) in attributes(body, 8)? {
        match kind {
            IFA_ADDRESS => addr.address = Some(ip_of(family, value)?),
            IFA_LOCAL => addr.local = Some(ip_of(family, value)?),
            _ => {}
        }
    }
    Ok(addr)
}

/// An `RTM_NEWROUTE` message.
pub fn read_route(message: &Message) -> Result<Route, NetlinkError> {
    read_route_reach(message).map(|(route, _)| route)
}

/// Whether a next hop's own attributes name a gateway.
fn names_gateway(attributes: &[(u16, &[u8])]) -> bool {
    attributes
        .iter()
        .any(|&(kind, _)| kind == RTA_GATEWAY || kind == RTA_VIA)
}

/// An `RTM_NEWROUTE` message, with how it reaches its destination.
pub fn read_route_reach(message: &Message) -> Result<(Route, Reach), NetlinkError> {
    if message.kind != RTM_NEWROUTE {
        return Err(NetlinkError::Malformed("not a route"));
    }
    let body = &message.body;
    if body.len() < 12 {
        return Err(NetlinkError::Malformed("a short route"));
    }
    let family = body[0];
    let dst_len = body[1];
    let mut route = Route {
        family,
        kind: body[7],
        table: u32::from(body[4]),
        dst: None,
        oifs: Vec::new(),
    };
    let attrs = attributes(body, 12)?;
    let mut reach = Reach {
        scope: body[6],
        gateway: names_gateway(&attrs),
    };
    for (kind, value) in attrs {
        match kind {
            RTA_DST => route.dst = Some((ip_of(family, value)?, dst_len)),
            RTA_OIF => route
                .oifs
                .push(u32_at(value, 0).ok_or(NetlinkError::Malformed("an output interface"))?),
            RTA_TABLE => {
                route.table = u32_at(value, 0).ok_or(NetlinkError::Malformed("a table"))?;
            }
            RTA_MULTIPATH => {
                // `rtnexthop`: len u16, flags u8, hops u8, ifindex i32, then
                // its own attributes.
                let mut at = 0;
                while at < value.len() {
                    let len =
                        u16_at(value, at).ok_or(NetlinkError::Malformed("a next hop"))? as usize;
                    let index =
                        u32_at(value, at + 4).ok_or(NetlinkError::Malformed("a next hop"))?;
                    if len < 8 || at + len > value.len() {
                        return Err(NetlinkError::Malformed("a next hop length"));
                    }
                    route.oifs.push(index);
                    reach.gateway |= names_gateway(&attributes(&value[at..at + len], 8)?);
                    at += align4(len);
                }
            }
            _ => {}
        }
    }
    Ok((route, reach))
}

/// A `NETLINK_ROUTE` socket of the calling thread's network namespace.
pub struct RouteSocket {
    fd: OwnedFd,
    seq: u32,
}

fn io_error(why: impl std::fmt::Display) -> NetlinkError {
    NetlinkError::Io(why.to_string())
}

impl RouteSocket {
    /// Opens one, close-on-exec, its reads bounded in time.
    pub fn open() -> Result<Self, NetlinkError> {
        let fd = rustix::net::socket_with(
            AddressFamily::NETLINK,
            SocketType::RAW,
            SocketFlags::CLOEXEC,
            None,
        )
        .map_err(io_error)?;
        rustix::net::sockopt::set_socket_timeout(
            &fd,
            rustix::net::sockopt::Timeout::Recv,
            Some(RECV_TIMEOUT),
        )
        .map_err(io_error)?;
        Ok(Self { fd, seq: 0 })
    }

    /// The cookie of the namespace the socket was opened in.
    pub fn netns_cookie(&self) -> Result<NetnsCookie, NetlinkError> {
        let mut raw: u64 = 0;
        let mut len = std::mem::size_of::<u64>() as libc::socklen_t;
        // SAFETY: the kernel writes at most `len` (8) bytes into `raw`, a
        // live `u64` of this frame, and the length it wrote into `len`; the
        // descriptor is this socket's own, open for as long as `self`.
        let got = unsafe {
            libc::getsockopt(
                self.fd.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_NETNS_COOKIE,
                std::ptr::addr_of_mut!(raw).cast(),
                &mut len,
            )
        };
        if got != 0 {
            return Err(io_error(std::io::Error::last_os_error()));
        }
        if len as usize != std::mem::size_of::<u64>() {
            return Err(NetlinkError::Malformed("a namespace cookie"));
        }
        NetnsCookie::new(raw).ok_or(NetlinkError::Malformed("a namespace cookie"))
    }

    fn send(&mut self, build: impl FnOnce(u32) -> Vec<u8>) -> Result<u32, NetlinkError> {
        self.seq = self.seq.wrapping_add(1);
        let bytes = build(self.seq);
        let sent = rustix::net::sendto(
            self.fd.as_fd(),
            &bytes,
            SendFlags::empty(),
            &SocketAddrNetlink::new(0, 0),
        )
        .map_err(io_error)?;
        if sent != bytes.len() {
            return Err(NetlinkError::Io("a short send".to_string()));
        }
        Ok(self.seq)
    }

    /// Every message of the reply to request `seq`, within the bounds.
    fn reply(&mut self, seq: u32) -> Result<Vec<Message>, NetlinkError> {
        let mut messages = Vec::new();
        let mut bytes = 0usize;
        let mut buffer = vec![0u8; RECV_BUFFER];
        loop {
            // `TRUNC` makes the second count the datagram's whole length.
            let (got, full) = rustix::net::recv(self.fd.as_fd(), &mut buffer[..], RecvFlags::TRUNC)
                .map_err(io_error)?;
            if full > got {
                return Err(NetlinkError::Malformed("a truncated datagram"));
            }
            bytes += got;
            let read = read_datagram(&buffer[..got], seq)?;
            messages.extend(read.messages);
            if bytes > DUMP_BYTES_MAX || messages.len() > DUMP_MESSAGES_MAX {
                return Err(NetlinkError::TooLarge);
            }
            if read.done {
                return Ok(messages);
            }
        }
    }

    /// One dump of `kind`, each message read by `read`.
    fn dump_of<T>(
        &mut self,
        kind: u16,
        read: fn(&Message) -> Result<T, NetlinkError>,
    ) -> Result<Vec<T>, NetlinkError> {
        let seq = self.send(|seq| dump_request(kind, seq))?;
        self.reply(seq)?.iter().map(read).collect()
    }

    /// The namespace's links, addresses and routes.
    pub fn dump(&mut self) -> Result<Dump, NetlinkError> {
        Ok(Dump {
            links: self.dump_of(RTM_GETLINK, read_link)?,
            addrs: self.dump_of(RTM_GETADDR, read_addr)?,
            routes: self.dump_of(RTM_GETROUTE, read_route)?,
        })
    }

    /// The namespace's addresses and routes, each route with its reach:
    /// the host's, for the egress table.
    pub fn host(&mut self) -> Result<HostDump, NetlinkError> {
        Ok(HostDump {
            addrs: self.dump_of(RTM_GETADDR, read_addr)?,
            routes: self.dump_of(RTM_GETROUTE, read_route_reach)?,
        })
    }

    /// Brings link `index` up, and waits for the kernel's acknowledgment.
    pub fn set_up(&mut self, index: u32) -> Result<(), NetlinkError> {
        let index = i32::try_from(index).map_err(|_| NetlinkError::Malformed("a link index"))?;
        let seq = self.send(|seq| {
            request(
                RTM_NEWLINK,
                NLM_F_ACK,
                seq,
                &ifinfomsg(index, IFF_UP, IFF_UP),
            )
        })?;
        let messages = self.reply(seq)?;
        if !messages.is_empty() {
            return Err(NetlinkError::Malformed("an answer to a link change"));
        }
        Ok(())
    }
}

/// A `NETLINK_ROUTE` socket of the calling thread's network namespace,
/// subscribed to its link, address and route changes, never read but to be
/// emptied: what wakes [`link_ready`]'s wait. Non-blocking.
pub struct EventSocket {
    fd: OwnedFd,
}

impl EventSocket {
    /// Opens one, close-on-exec, bound to the groups of links, addresses
    /// and routes.
    pub fn open() -> Result<Self, NetlinkError> {
        let fd = rustix::net::socket_with(
            AddressFamily::NETLINK,
            SocketType::RAW,
            SocketFlags::CLOEXEC | SocketFlags::NONBLOCK,
            None,
        )
        .map_err(io_error)?;
        let groups = RTMGRP_LINK
            | RTMGRP_IPV4_IFADDR
            | RTMGRP_IPV4_ROUTE
            | RTMGRP_IPV6_IFADDR
            | RTMGRP_IPV6_ROUTE;
        rustix::net::bind(&fd, &SocketAddrNetlink::new(0, groups)).map_err(io_error)?;
        Ok(Self { fd })
    }

    /// Reads and drops what is queued: at most [`DRAIN_MAX`] datagrams. An
    /// overrun (`ENOBUFS`) is a change like any other.
    pub fn drain(&mut self) -> Result<(), NetlinkError> {
        let mut buffer = vec![0u8; RECV_BUFFER];
        for _ in 0..DRAIN_MAX {
            match rustix::net::recv(self.fd.as_fd(), &mut buffer[..], RecvFlags::TRUNC) {
                Ok(_) | Err(rustix::io::Errno::NOBUFS) | Err(rustix::io::Errno::INTR) => {}
                Err(rustix::io::Errno::AGAIN) => return Ok(()),
                Err(errno) => return Err(io_error(errno)),
            }
        }
        Ok(())
    }
}

impl AsFd for EventSocket {
    fn as_fd(&self) -> std::os::fd::BorrowedFd<'_> {
        self.fd.as_fd()
    }
}

#[cfg(test)]
#[path = "netlink/tests.rs"]
mod tests;
