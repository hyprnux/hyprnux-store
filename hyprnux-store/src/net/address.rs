//! Which addresses a catalog request may connect to: an allow-list.
//!
//! An IPv4 address is public only inside the unicast range
//! (`1.0.0.0`–`223.255.255.255`) and outside every block of the IANA IPv4
//! special-purpose registry, globally reachable ones included (AS112,
//! AMT). An IPv6 address is public only inside `2000::/3` and outside the
//! IANA IPv6 special-purpose registry; the global sub-blocks of
//! `2001::/23` are the one exception the registry itself marks reachable.
//! The forms that carry an IPv4 address (v4-mapped, NAT64, 6to4, Teredo)
//! are decoded and the IPv4 inside is held to the IPv4 rules. Anything no
//! rule names is refused: `::/96` (IPv4-compatible), `100::/64` and every
//! block outside `2000::/3` fall to [`AddressClass::NotGlobalUnicast`].

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// What an address is. Only [`Public`](Self::Public) is connected to by a
/// catalog request; the others name the reason, for Advanced (never the
/// address itself).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddressClass {
    Public,
    /// `0.0.0.0/8`, `::/128`.
    Unspecified,
    /// `127.0.0.0/8`, `::1/128`.
    Loopback,
    /// `10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`.
    Private,
    /// `100.64.0.0/10`, carrier-grade NAT.
    SharedAddressSpace,
    /// `169.254.0.0/16`.
    LinkLocal,
    /// `192.0.0.0/24`.
    IetfProtocol,
    /// `192.0.2.0/24`, `198.51.100.0/24`, `203.0.113.0/24`,
    /// `2001:db8::/32`, `3fff::/20`.
    Documentation,
    /// `192.31.196.0/24`, `192.175.48.0/24`, `2620:4f:8000::/48`.
    As112,
    /// `192.52.193.0/24`.
    Amt,
    /// `192.88.99.0/24`, the old 6to4 relay anycast.
    Relay6to4,
    /// `198.18.0.0/15`, `2001:2::/48`.
    Benchmarking,
    /// `224.0.0.0/4`.
    Multicast,
    /// `240.0.0.0/4` (the broadcast address included).
    Reserved,
    /// `2001::/23` outside its globally reachable sub-blocks.
    IetfProtocolV6,
    /// `5f00::/16`, segment routing identifiers.
    Srv6,
    /// IPv6 outside `2000::/3`: unique local, link-local, site-local,
    /// multicast, discard-only, IPv4-compatible and every unassigned block.
    NotGlobalUnicast,
}

impl AddressClass {
    /// A fixed word for Advanced and the tests.
    pub fn word(self) -> &'static str {
        match self {
            Self::Public => "public",
            Self::Unspecified => "unspecified",
            Self::Loopback => "loopback",
            Self::Private => "private",
            Self::SharedAddressSpace => "shared address space",
            Self::LinkLocal => "link-local",
            Self::IetfProtocol => "IETF protocol assignment",
            Self::Documentation => "documentation",
            Self::As112 => "AS112",
            Self::Amt => "AMT",
            Self::Relay6to4 => "6to4 relay",
            Self::Benchmarking => "benchmarking",
            Self::Multicast => "multicast",
            Self::Reserved => "reserved",
            Self::IetfProtocolV6 => "IETF protocol assignment",
            Self::Srv6 => "segment routing",
            Self::NotGlobalUnicast => "not global unicast",
        }
    }
}

/// One block: the prefix as an integer, its length, its class.
struct V4Block(u32, u8, AddressClass);

/// The IANA IPv4 special-purpose registry, plus multicast and the reserved
/// range, in full. Whether a block is "globally reachable" in the registry
/// does not matter: every one is refused.
const V4_SPECIAL: &[V4Block] = &[
    V4Block(0x0000_0000, 8, AddressClass::Unspecified),
    V4Block(0x0a00_0000, 8, AddressClass::Private),
    V4Block(0x6440_0000, 10, AddressClass::SharedAddressSpace),
    V4Block(0x7f00_0000, 8, AddressClass::Loopback),
    V4Block(0xa9fe_0000, 16, AddressClass::LinkLocal),
    V4Block(0xac10_0000, 12, AddressClass::Private),
    V4Block(0xc000_0000, 24, AddressClass::IetfProtocol),
    V4Block(0xc000_0200, 24, AddressClass::Documentation),
    V4Block(0xc01f_c400, 24, AddressClass::As112),
    V4Block(0xc034_c100, 24, AddressClass::Amt),
    V4Block(0xc058_6300, 24, AddressClass::Relay6to4),
    V4Block(0xc0a8_0000, 16, AddressClass::Private),
    V4Block(0xc0af_3000, 24, AddressClass::As112),
    V4Block(0xc612_0000, 15, AddressClass::Benchmarking),
    V4Block(0xc633_6400, 24, AddressClass::Documentation),
    V4Block(0xcb00_7100, 24, AddressClass::Documentation),
    V4Block(0xe000_0000, 4, AddressClass::Multicast),
    V4Block(0xf000_0000, 4, AddressClass::Reserved),
];

const fn in_v4_block(address: u32, prefix: u32, len: u8) -> bool {
    let mask = if len == 0 { 0 } else { u32::MAX << (32 - len) };
    address & mask == prefix
}

/// The class of an IPv4 address.
pub fn classify_v4(address: Ipv4Addr) -> AddressClass {
    let bits = u32::from(address);
    if let Some(block) = V4_SPECIAL
        .iter()
        .find(|block| in_v4_block(bits, block.0, block.1))
    {
        return block.2;
    }
    // The positive rule: unicast only. Every address outside it is in a
    // block above already; the check stays so a gap in the table refuses.
    if (1..=223).contains(&address.octets()[0]) {
        AddressClass::Public
    } else {
        AddressClass::Reserved
    }
}

const fn in_v6_block(address: u128, prefix: u128, len: u8) -> bool {
    let mask = if len == 0 {
        0
    } else {
        u128::MAX << (128 - len)
    };
    address & mask == prefix
}

/// The globally reachable sub-blocks of `2001::/23` (the registry's own
/// marks): PCP, TURN and DNS-SD anycast, AMT, AS112-v6, ORCHIDv2 and drone
/// remote ID.
const V6_IETF_GLOBAL: &[(u128, u8)] = &[
    (0x2001_0001_0000_0000_0000_0000_0000_0001, 128),
    (0x2001_0001_0000_0000_0000_0000_0000_0002, 128),
    (0x2001_0001_0000_0000_0000_0000_0000_0003, 128),
    (0x2001_0003_0000_0000_0000_0000_0000_0000, 32),
    (0x2001_0004_0112_0000_0000_0000_0000_0000, 48),
    (0x2001_0020_0000_0000_0000_0000_0000_0000, 28),
    (0x2001_0030_0000_0000_0000_0000_0000_0000, 28),
];

/// The blocks of `2000::/3` the registry lists, other than `2001::/23`
/// (Teredo and 6to4 are decoded, not here).
const V6_SPECIAL: &[(u128, u8, AddressClass)] = &[
    (
        0x2001_0db8_0000_0000_0000_0000_0000_0000,
        32,
        AddressClass::Documentation,
    ),
    (
        0x2620_004f_8000_0000_0000_0000_0000_0000,
        48,
        AddressClass::As112,
    ),
    (
        0x3fff_0000_0000_0000_0000_0000_0000_0000,
        20,
        AddressClass::Documentation,
    ),
    (
        0x5f00_0000_0000_0000_0000_0000_0000_0000,
        16,
        AddressClass::Srv6,
    ),
];

fn v4_at(bits: u128, shift: u32) -> Ipv4Addr {
    Ipv4Addr::from((bits >> shift) as u32)
}

/// The worst class among `addresses`: the first that is not public, else
/// public.
fn worst(addresses: impl IntoIterator<Item = Ipv4Addr>) -> AddressClass {
    addresses
        .into_iter()
        .map(classify_v4)
        .find(|class| *class != AddressClass::Public)
        .unwrap_or(AddressClass::Public)
}

/// The class of an IPv6 address.
pub fn classify_v6(address: Ipv6Addr) -> AddressClass {
    let bits = u128::from(address);
    if bits == 0 {
        return AddressClass::Unspecified;
    }
    if bits == 1 {
        return AddressClass::Loopback;
    }
    // v4-mapped, `::ffff:0:0/96`: the socket connects to the IPv4 inside.
    if in_v6_block(bits, 0xffff_0000_0000, 96) {
        return classify_v4(v4_at(bits, 0));
    }
    // NAT64, `64:ff9b::/96`: the translator connects to the IPv4 inside.
    if in_v6_block(bits, 0x0064_ff9b_0000_0000_0000_0000_0000_0000, 96) {
        return classify_v4(v4_at(bits, 0));
    }
    // Local-use NAT64, `64:ff9b:1::/48`: the operator picks where the IPv4
    // sits (RFC 6052 prefix lengths 48, 56, 64 or 96 inside it), so every
    // place must hold a public address.
    if in_v6_block(bits, 0x0064_ff9b_0001_0000_0000_0000_0000_0000, 48) {
        let at_48 = (((bits >> 64) & 0xffff) << 16 | ((bits >> 40) & 0xffff)) as u32;
        let at_56 = (((bits >> 64) & 0xff) << 24 | ((bits >> 32) & 0xff_ffff)) as u32;
        let at_64 = ((bits >> 24) & 0xffff_ffff) as u32;
        return worst([
            Ipv4Addr::from(at_48),
            Ipv4Addr::from(at_56),
            Ipv4Addr::from(at_64),
            v4_at(bits, 0),
        ]);
    }
    // The positive rule: global unicast only (a registry block outside it
    // keeps its own name).
    if !in_v6_block(bits, 0x2000_0000_0000_0000_0000_0000_0000_0000, 3) {
        return special_v6(bits).unwrap_or(AddressClass::NotGlobalUnicast);
    }
    // Teredo, `2001::/32`: the server's IPv4, and the client's, stored
    // inverted in the last 32 bits.
    if in_v6_block(bits, 0x2001_0000_0000_0000_0000_0000_0000_0000, 32) {
        let server = v4_at(bits, 64);
        let client = Ipv4Addr::from(!((bits & 0xffff_ffff) as u32));
        return worst([server, client]);
    }
    if in_v6_block(bits, 0x2001_0000_0000_0000_0000_0000_0000_0000, 23) {
        if V6_IETF_GLOBAL
            .iter()
            .any(|(prefix, len)| in_v6_block(bits, *prefix, *len))
        {
            return AddressClass::Public;
        }
        if in_v6_block(bits, 0x2001_0002_0000_0000_0000_0000_0000_0000, 48) {
            return AddressClass::Benchmarking;
        }
        return AddressClass::IetfProtocolV6;
    }
    // 6to4, `2002::/16`: the IPv4 after the prefix.
    if in_v6_block(bits, 0x2002_0000_0000_0000_0000_0000_0000_0000, 16) {
        return classify_v4(v4_at(bits, 80));
    }
    special_v6(bits).unwrap_or(AddressClass::Public)
}

fn special_v6(bits: u128) -> Option<AddressClass> {
    V6_SPECIAL
        .iter()
        .find(|(prefix, len, _)| in_v6_block(bits, *prefix, *len))
        .map(|(_, _, class)| *class)
}

/// The class of `address`.
pub fn classify(address: IpAddr) -> AddressClass {
    match address {
        IpAddr::V4(v4) => classify_v4(v4),
        IpAddr::V6(v6) => classify_v6(v6),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn class(text: &str) -> AddressClass {
        classify(text.parse().unwrap())
    }

    #[track_caller]
    fn assert_all(cases: &[(&str, AddressClass)]) {
        for (address, expected) in cases {
            assert_eq!(class(address), *expected, "{address}");
        }
    }

    #[test]
    fn every_ipv4_special_block_is_refused_at_both_ends() {
        use AddressClass::*;
        assert_all(&[
            ("0.0.0.0", Unspecified),
            ("0.255.255.255", Unspecified),
            ("10.0.0.0", Private),
            ("10.255.255.255", Private),
            ("100.64.0.0", SharedAddressSpace),
            ("100.127.255.255", SharedAddressSpace),
            ("127.0.0.1", Loopback),
            ("127.255.255.255", Loopback),
            ("169.254.0.0", LinkLocal),
            ("169.254.255.255", LinkLocal),
            ("172.16.0.0", Private),
            ("172.31.255.255", Private),
            ("192.0.0.0", IetfProtocol),
            ("192.0.0.9", IetfProtocol),
            ("192.0.0.255", IetfProtocol),
            ("192.0.2.0", Documentation),
            ("192.0.2.255", Documentation),
            ("192.31.196.0", As112),
            ("192.31.196.255", As112),
            ("192.52.193.0", Amt),
            ("192.52.193.255", Amt),
            ("192.88.99.0", Relay6to4),
            ("192.88.99.255", Relay6to4),
            ("192.168.0.0", Private),
            ("192.168.255.255", Private),
            ("192.175.48.0", As112),
            ("192.175.48.255", As112),
            ("198.18.0.0", Benchmarking),
            ("198.19.255.255", Benchmarking),
            ("198.51.100.0", Documentation),
            ("198.51.100.255", Documentation),
            ("203.0.113.0", Documentation),
            ("203.0.113.255", Documentation),
            ("224.0.0.1", Multicast),
            ("239.255.255.255", Multicast),
            ("240.0.0.0", Reserved),
            ("255.255.255.255", Reserved),
        ]);
    }

    #[test]
    fn the_neighbours_of_the_ipv4_blocks_are_public() {
        for address in [
            "1.0.0.0",
            "9.255.255.255",
            "11.0.0.0",
            "100.63.255.255",
            "100.128.0.0",
            "126.255.255.255",
            "128.0.0.0",
            "169.253.255.255",
            "172.15.255.255",
            "172.32.0.0",
            "192.0.1.0",
            "192.0.3.0",
            "192.31.195.255",
            "192.31.197.0",
            "192.52.192.255",
            "192.88.98.255",
            "192.167.255.255",
            "192.169.0.0",
            "192.175.47.255",
            "198.17.255.255",
            "198.20.0.0",
            "203.0.112.255",
            "223.255.255.255",
            "95.217.163.246",
        ] {
            assert_eq!(class(address), AddressClass::Public, "{address}");
        }
    }

    #[test]
    fn every_ipv6_special_block_is_refused() {
        use AddressClass::*;
        assert_all(&[
            ("::", Unspecified),
            ("::1", Loopback),
            // IPv4-compatible (deprecated): in no rule, refused by default.
            ("::8.8.8.8", NotGlobalUnicast),
            ("::2", NotGlobalUnicast),
            // Discard-only.
            ("100::1", NotGlobalUnicast),
            ("100::ffff:ffff:ffff:ffff", NotGlobalUnicast),
            // IPv4/IPv6 translation, SIIT.
            ("::ffff:0:8.8.8.8", NotGlobalUnicast),
            ("fc00::1", NotGlobalUnicast),
            ("fdff:ffff::1", NotGlobalUnicast),
            ("fe80::1", NotGlobalUnicast),
            ("febf::1", NotGlobalUnicast),
            ("fec0::1", NotGlobalUnicast),
            ("ff02::1", NotGlobalUnicast),
            ("ff0e::1", NotGlobalUnicast),
            ("2001:db8::1", Documentation),
            ("2001:db8:ffff::1", Documentation),
            ("3fff::1", Documentation),
            ("3fff:fff::1", Documentation),
            ("2620:4f:8000::1", As112),
            ("5f00::1", Srv6),
            ("2001:2::1", Benchmarking),
            ("2001:10::1", IetfProtocolV6),
            ("2001:1::4", IetfProtocolV6),
            ("2001:5::1", IetfProtocolV6),
            ("2001:1ff::1", IetfProtocolV6),
        ]);
    }

    #[test]
    fn the_global_sub_blocks_of_2001_23_are_public() {
        for address in [
            "2001:1::1",
            "2001:1::2",
            "2001:1::3",
            "2001:3::1",
            "2001:4:112::1",
            "2001:20::1",
            "2001:2f::1",
            "2001:30::1",
        ] {
            assert_eq!(class(address), AddressClass::Public, "{address}");
        }
        // Just past 2001::/23.
        assert_eq!(class("2001:200::1"), AddressClass::Public);
    }

    #[test]
    fn the_forms_that_carry_an_ipv4_address_are_decoded() {
        use AddressClass::*;
        assert_all(&[
            // v4-mapped.
            ("::ffff:127.0.0.1", Loopback),
            ("::ffff:10.1.2.3", Private),
            ("::ffff:8.8.8.8", Public),
            // NAT64, well-known prefix.
            ("64:ff9b::10.0.0.1", Private),
            ("64:ff9b::192.168.1.1", Private),
            ("64:ff9b::8.8.8.8", Public),
            // 6to4: 2002:AABB:CCDD::/48 holds AA.BB.CC.DD.
            ("2002:0a00:0001::1", Private),
            ("2002:7f00:0001::1", Loopback),
            ("2002:c0a8:0101::1", Private),
            ("2002:0808:0808::1", Public),
            // Teredo: server 8.8.8.8 (0808:0808), client stored inverted.
            // !0x0a000001 = f5ff:fffe: the client is 10.0.0.1.
            ("2001:0:808:808::f5ff:fffe", Private),
            // Server private.
            ("2001:0:a00:1::f7f7:f7f7", Private),
            // Both public: client 8.8.8.8 = !f7f7:f7f7.
            ("2001:0:808:808::f7f7:f7f7", Public),
        ]);
    }

    #[test]
    fn local_use_nat64_needs_every_place_public() {
        // The /96 place holds 8.8.8.8 but the /64 place reads the zero
        // bits: 0.0.0.0, refused.
        assert_eq!(class("64:ff9b:1::8.8.8.8"), AddressClass::Unspecified);
        // Every place public (all bits set to 8s): refused only if one is not.
        assert_eq!(class("64:ff9b:1:808:808:808:808:808"), AddressClass::Public);
        assert_eq!(class("64:ff9b:1:a00:a:a00:a00:a00"), AddressClass::Private);
    }

    /// The classifier is an allow-list: an address no rule names is
    /// refused, never public by default.
    #[test]
    fn an_address_in_no_listed_block_is_refused() {
        for address in [
            "4000::1",
            "6000::1",
            "8000::1",
            "a000::1",
            "c000::1",
            "e000::1",
            "1::1",
            "1fff:ffff::1",
            "64:ff9a::1",
            "64:ff9b:2::1",
        ] {
            assert_eq!(class(address), AddressClass::NotGlobalUnicast, "{address}");
        }
        // IPv4: the positive range ends at 223; the reserved block covers
        // the rest, and the range check refuses even if it did not.
        assert_ne!(
            classify_v4(Ipv4Addr::new(224, 0, 0, 0)),
            AddressClass::Public
        );
        assert_ne!(classify_v4(Ipv4Addr::new(0, 0, 0, 1)), AddressClass::Public);
        // Ordinary global unicast is public.
        assert_eq!(class("2a01:4f9:c010:9da2::1"), AddressClass::Public);
        assert_eq!(class("2606:4700::1111"), AddressClass::Public);
    }

    #[test]
    fn every_class_has_a_word() {
        for class in [
            AddressClass::Public,
            AddressClass::Private,
            AddressClass::NotGlobalUnicast,
        ] {
            assert!(!class.word().is_empty());
        }
    }
}
