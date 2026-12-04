use std::collections::{BTreeMap, BTreeSet};

use super::*;
use crate::helper::aur::build::paths;
use crate::helper::aur::net::netlink::{Addr, Link, Route};
use crate::helper::aur::net::table;
use crate::helper::aur::stage::netcheck::{self, NetCheckError};
use crate::helper::aur::stage::plan::NetRule;
use crate::ident::TransactionId;

const I: &str = "0123456789abcdef0123456789abcdef";

fn id() -> BuildId {
    BuildId::new(I.parse::<TransactionId>().unwrap()).unwrap()
}

fn n(index: usize) -> NodeIndex {
    NodeIndex::new(index).unwrap()
}

fn lo_only() -> Dump {
    Dump {
        links: vec![Link {
            index: 1,
            name: "lo".into(),
            flags: 0,
        }],
        addrs: vec![Addr {
            family: 2,
            prefix_len: 8,
            index: 1,
            address: Some("127.0.0.1".parse().unwrap()),
            local: Some("127.0.0.1".parse().unwrap()),
        }],
        routes: vec![Route {
            family: 2,
            kind: 2,
            table: 255,
            dst: Some(("127.0.0.1".parse().unwrap(), 32)),
            oifs: vec![1],
        }],
    }
}

/// A namespace pasta linked: `lo`, and the host's link, up, addressed,
/// with a default route through it.
fn linked() -> Dump {
    let mut dump = lo_only();
    dump.links.push(Link {
        index: 2,
        name: "enp1s0".into(),
        flags: crate::helper::aur::net::netlink::IFF_UP,
    });
    dump.addrs.push(Addr {
        family: 2,
        prefix_len: 24,
        index: 2,
        address: Some("192.168.1.20".parse().unwrap()),
        local: Some("192.168.1.20".parse().unwrap()),
    });
    dump.routes.push(Route {
        family: 2,
        kind: crate::helper::aur::net::netlink::RTN_UNICAST,
        table: 254,
        dst: None,
        oifs: vec![2],
    });
    dump
}

/// The first inode nsfs hands out here.
const FIRST_INODE: u64 = 4_026_532_001;

/// Records each call; every step can be made to fail. Its namespaces get
/// what the kernel gives: the lowest inode no live namespace has (nsfs's
/// pool), and a cookie never given before.
#[derive(Default)]
struct Fake {
    calls: Vec<String>,
    holders: BTreeSet<String>,
    /// The inode of each live namespace, by holder or by name.
    inodes: BTreeMap<String, u64>,
    /// Every namespace made: its inode and cookie.
    made: Vec<(u64, NetnsCookie)>,
    cookies: u64,
    /// The next holder binds this namespace again (its cookie) instead of
    /// a new one.
    reuse: Option<NetnsCookie>,
    fail: BTreeSet<&'static str>,
    /// The listing `load_rules` returns instead of the right one.
    listing: Option<Vec<u8>>,
    /// The dump instead of `lo` alone.
    dump: Option<Dump>,
    /// The host instead of [`table::tests::host`].
    host: Option<HostDump>,
    running: usize,
    /// The holders whose pasta runs: their dump is pasta's link
    /// ([`linked`]) once [`Fake::changes_before_ready`] changes were seen.
    pastas: BTreeSet<String>,
    /// How many waits end in a change before pasta's link is up.
    changes_before_ready: usize,
    /// pasta ends during its wait.
    pasta_dies: bool,
    /// The wait's deadline passes.
    stall: bool,
    /// pasta is gone when its liveness is read.
    dead: bool,
    /// A run folder the resolvers' file is really written in.
    run: Option<std::path::PathBuf>,
}

impl Fake {
    fn failing(step: &'static str) -> Self {
        Self {
            fail: [step].into(),
            ..Self::default()
        }
    }

    /// A namespace as the kernel makes one, live under `name` until
    /// [`Fake::free`].
    fn namespace(&mut self, name: &str) -> NetnsCookie {
        let inode = (FIRST_INODE..)
            .find(|inode| !self.inodes.values().any(|live| live == inode))
            .unwrap();
        self.inodes.insert(name.into(), inode);
        self.cookies += 1;
        let cookie = self.reuse.take().unwrap_or(NetnsCookie::of(self.cookies));
        self.made.push((inode, cookie));
        cookie
    }

    /// The namespace's last reference is gone: its inode is free again.
    fn free(&mut self, name: &str) {
        self.inodes.remove(name);
    }

    /// `path` of the build's run folder, in [`Fake::run`].
    fn in_run(&self, path: &str) -> Option<std::path::PathBuf> {
        let run = self.run.as_ref()?;
        let rel = path.strip_prefix(&format!("/run/hyprnux-store/{I}/"))?;
        Some(run.join(rel))
    }

    fn check(&self, step: &'static str) -> Result<(), String> {
        if self.fail.contains(step) {
            Err(format!("{step} failed"))
        } else {
            Ok(())
        }
    }
}

impl NetPrims for Fake {
    type Pasta = String;
    type Watch = String;

    fn host_networks(&mut self) -> Result<HostDump, String> {
        self.calls.push("host".into());
        self.check("host")?;
        Ok(self.host.clone().unwrap_or_else(table::tests::host))
    }

    fn make_holder(&mut self, holder: &str) -> Result<NetnsCookie, String> {
        self.calls.push(format!("holder {holder}"));
        self.check("holder")?;
        if !self.holders.insert(holder.into()) {
            return Err("exists".into());
        }
        if let Some(file) = self.in_run(holder) {
            std::fs::write(file, b"").unwrap();
        }
        Ok(self.namespace(holder))
    }

    fn load_rules(&mut self, holder: &str, ruleset: &str) -> Result<Vec<u8>, String> {
        let table = "table inet hyprnux_aurbuild {";
        let reload = format!("delete table inet hyprnux_aurbuild\n{table}");
        let kind = if ruleset.starts_with(&reload) {
            "reload"
        } else {
            assert!(ruleset.starts_with(table));
            "rules"
        };
        self.calls.push(format!("{kind} {holder}"));
        self.check("rules")?;
        Ok(self
            .listing
            .clone()
            .unwrap_or_else(|| serde_json::to_vec(&table::tests::listing()).unwrap()))
    }

    fn start_pasta(&mut self, argv: &PastaArgv) -> Result<String, String> {
        let args = argv.args();
        assert_eq!(args[0], "--userns");
        assert_eq!(args[2], "--netns");
        assert_eq!(paths::userns_of(&args[3]).as_ref(), Some(&args[1]));
        let netns = args[3].clone();
        self.calls.push(format!("pasta {netns}"));
        self.check("pasta")?;
        self.running += 1;
        self.pastas.insert(netns.clone());
        Ok(netns)
    }

    fn stop_pasta(&mut self, pasta: String) -> Result<(), String> {
        self.calls.push(format!("stop {pasta}"));
        self.check("stop")?;
        self.running -= 1;
        self.pastas.remove(&pasta);
        Ok(())
    }

    fn dump(&mut self, holder: &str) -> Result<Dump, String> {
        self.calls.push(format!("dump {holder}"));
        self.check("dump")?;
        if self.pastas.contains(holder) {
            if self.changes_before_ready == 0 {
                return Ok(linked());
            }
            return Ok(lo_only());
        }
        Ok(self.dump.clone().unwrap_or_else(lo_only))
    }

    fn watch(&mut self, holder: &str) -> Result<String, String> {
        self.calls.push(format!("watch {holder}"));
        self.check("watch")?;
        Ok(holder.into())
    }

    fn wait(
        &mut self,
        pasta: &mut String,
        watch: &mut String,
        _deadline: Instant,
    ) -> Result<Wake, String> {
        assert_eq!(pasta, watch);
        self.calls.push(format!("wait {watch}"));
        self.check("wait")?;
        if self.pasta_dies {
            return Ok(Wake::Ended(
                "Code(1): Couldn't switch to pasta namespaces".into(),
            ));
        }
        if self.stall {
            return Ok(Wake::Deadline);
        }
        self.changes_before_ready = self.changes_before_ready.saturating_sub(1);
        Ok(Wake::Changed)
    }

    fn alive(&mut self, pasta: &mut String) -> Result<bool, String> {
        self.calls.push(format!("alive {pasta}"));
        self.check("alive")?;
        Ok(!self.dead)
    }

    fn remove_holder(&mut self, holder: &str) -> Result<(), String> {
        self.calls.push(format!("remove {holder}"));
        self.check("remove")?;
        self.holders.remove(holder);
        if let Some(file) = self.in_run(holder) {
            let _ = std::fs::remove_file(file);
        }
        // pasta is stopped first: the holder was the last reference.
        self.free(holder);
        Ok(())
    }

    fn holder_exists(&mut self, holder: &str) -> Result<bool, String> {
        self.calls.push(format!("exists {holder}"));
        self.check("exists")?;
        Ok(self.holders.contains(holder))
    }

    fn write_resolv(&mut self) -> Result<(), String> {
        self.calls.push("resolv".into());
        self.check("resolv")?;
        let Some(run) = &self.run else {
            return Ok(());
        };
        let dir = rustix::fs::open(
            run,
            rustix::fs::OFlags::RDONLY | rustix::fs::OFlags::DIRECTORY,
            rustix::fs::Mode::empty(),
        )
        .map_err(|errno| errno.to_string())?;
        crate::helper::aur::net::resolv::write(std::os::fd::AsFd::as_fd(&dir))
    }
}

fn fetch_holder() -> String {
    format!("/run/hyprnux-store/{I}/fetch.netns")
}

fn optin_holder(node: usize) -> String {
    format!("/run/hyprnux-store/{I}/optin-{node}.netns")
}

#[test]
fn the_fetch_namespace_is_made_in_order() {
    let mut networks = Networks::new(Fake::default(), id());
    let fetch = networks.make_fetch().unwrap();
    assert_eq!(fetch.id(), &id());
    let h = fetch_holder();
    assert_eq!(
        networks.prims().calls,
        [
            format!("holder {h}"),
            "host".into(),
            format!("rules {h}"),
            format!("pasta {h}"),
            format!("watch {h}"),
            format!("dump {h}"),
            format!("alive {h}"),
            "resolv".into(),
        ]
    );
    assert_eq!(networks.prims().running, 1);
    assert_eq!(
        fetch.resolv().path(),
        format!("/run/hyprnux-store/{I}/resolv.conf")
    );
    // A second one refuses before touching anything.
    assert!(matches!(networks.make_fetch(), Err(NetError::Setup(_))));
    assert_eq!(networks.prims().calls.len(), 8);
}

#[test]
fn a_table_read_back_that_differs_refuses_and_starts_no_pasta() {
    let mut listing = table::tests::listing();
    listing["nftables"]
        .as_array_mut()
        .unwrap()
        .retain(|item| item.get("rule").is_none());
    let fake = Fake {
        listing: Some(serde_json::to_vec(&listing).unwrap()),
        ..Fake::default()
    };
    let mut networks = Networks::new(fake, id());
    let refused = networks.make_fetch().unwrap_err();
    assert_eq!(refused.reason(), AurReason::NetworkSetup);
    let prims = networks.prims();
    assert!(!prims.calls.iter().any(|call| call.starts_with("pasta")));
    assert_eq!(
        prims.calls.last().unwrap(),
        &format!("remove {}", fetch_holder())
    );
    assert!(prims.holders.is_empty());
}

#[test]
fn each_failing_step_refuses_and_undoes_what_was_made() {
    for step in [
        "holder", "host", "rules", "pasta", "watch", "dump", "alive", "resolv",
    ] {
        let mut networks = Networks::new(Fake::failing(step), id());
        let refused = networks.make_fetch().unwrap_err();
        assert_eq!(refused.reason(), AurReason::NetworkSetup, "{step}");
        assert!(networks.prims().holders.is_empty(), "{step}");
        assert_eq!(networks.prims().running, 0, "{step}");
        assert!(networks.clean().is_empty(), "{step}");
    }
}

#[test]
fn the_cut_stops_pasta_checks_lo_and_removes_the_holder() {
    let mut networks = Networks::new(Fake::default(), id());
    let fetch = networks.make_fetch().unwrap();
    let cookie = fetch.cookie();
    let cut = networks.cut(fetch).unwrap();
    assert_eq!(cut.dead_cookie(), Some(cookie));
    let h = fetch_holder();
    assert_eq!(
        networks.prims().calls[8..],
        [
            format!("stop {h}"),
            format!("dump {h}"),
            format!("remove {h}")
        ]
    );
    assert_eq!(networks.prims().running, 0);
    assert!(networks.prims().holders.is_empty());
}

#[test]
fn pasta_still_alive_refuses_the_cut() {
    let mut networks = Networks::new(Fake::default(), id());
    let fetch = networks.make_fetch().unwrap();
    networks.prims.fail.insert("stop");
    let made = networks.prims().calls.len();
    let refused = networks.cut(fetch).unwrap_err();
    assert_eq!(refused.reason(), AurReason::NetworkCut);
    // Making it dumped while waiting for pasta; the cut never dumps.
    assert!(!networks.prims().calls[made..]
        .iter()
        .any(|call| call.starts_with("dump")));
}

#[test]
fn an_extra_link_refuses_the_cut() {
    let mut extra = lo_only();
    extra.links.push(Link {
        index: 2,
        name: "eth0".into(),
        flags: 0,
    });
    let mut route_out = lo_only();
    route_out.routes[0].oifs = vec![2];
    let mut address_out = lo_only();
    address_out.addrs[0].index = 2;
    for dump in [extra, route_out, address_out] {
        let mut networks = Networks::new(Fake::default(), id());
        let fetch = networks.make_fetch().unwrap();
        networks.prims.dump = Some(dump);
        let refused = networks.cut(fetch).unwrap_err();
        assert_eq!(refused.reason(), AurReason::NetworkCut);
        // The holder stays until the clean, which removes it.
        assert!(!networks.prims().holders.is_empty());
        assert!(networks.clean().is_empty());
        assert!(networks.prims().holders.is_empty());
    }
}

#[test]
fn a_busy_holder_refuses_the_cut() {
    let mut networks = Networks::new(Fake::default(), id());
    let fetch = networks.make_fetch().unwrap();
    networks.prims.fail.insert("remove");
    let refused = networks.cut(fetch).unwrap_err();
    assert_eq!(refused.reason(), AurReason::NetworkCut);
    assert_eq!(networks.clean().len(), 1);
}

#[test]
fn never_made_holds_the_holder_absent() {
    let mut networks = Networks::new(Fake::default(), id());
    let cut = networks.never_made().unwrap();
    assert_eq!(cut.dead_cookie(), None);

    let mut present = Fake::default();
    present.holders.insert(fetch_holder());
    let mut networks = Networks::new(present, id());
    assert_eq!(
        networks.never_made().unwrap_err().reason(),
        AurReason::NetworkCut
    );

    let mut networks = Networks::new(Fake::failing("exists"), id());
    assert!(networks.never_made().is_err());

    // Once a fetch namespace was made, never_made refuses.
    let mut networks = Networks::new(Fake::default(), id());
    let fetch = networks.make_fetch().unwrap();
    networks.cut(fetch).unwrap();
    assert!(networks.never_made().is_err());
}

#[test]
fn an_optin_namespace_is_new_and_ends() {
    let mut networks = Networks::new(Fake::default(), id());
    let fetch = networks.make_fetch().unwrap();
    let cut = networks.cut(fetch).unwrap();
    let optin = networks.make_optin(&cut, n(3)).unwrap();
    assert_eq!(optin.node(), n(3));
    assert_ne!(Some(optin.cookie()), cut.dead_cookie());
    let h = optin_holder(3);
    let at = networks
        .prims()
        .calls
        .iter()
        .position(|c| c == &format!("pasta {h}"));
    assert_eq!(
        networks.prims().calls[at.unwrap() + 1..at.unwrap() + 5],
        [
            format!("watch {h}"),
            format!("dump {h}"),
            format!("alive {h}"),
            "resolv".into(),
        ]
    );
    assert_eq!(optin.resolv(), &ResolvConf::of(&id()));
    networks.end_optin(optin).unwrap();
    assert!(networks.prims().holders.is_empty());
    assert_eq!(networks.prims().running, 0);
    assert_eq!(
        networks.prims().calls.last().unwrap(),
        &format!("remove {h}")
    );
}

/// After the cut nothing holds the fetch namespace: the next namespace
/// made gets its inode, and is still a new one.
#[test]
fn a_new_namespace_on_a_freed_inode_is_new() {
    let mut networks = Networks::new(Fake::default(), id());
    let fetch = networks.make_fetch().unwrap();
    let cut = networks.cut(fetch).unwrap();
    let first = networks.make_optin(&cut, n(0)).unwrap();
    networks.end_optin(first).unwrap();
    // A second opt-in after the first ended.
    let second = networks.make_optin(&cut, n(1)).unwrap();
    let made = &networks.prims().made;
    assert_eq!(made.len(), 3);
    assert!(made.iter().all(|&(inode, _)| inode == FIRST_INODE));
    assert_ne!(Some(second.cookie()), cut.dead_cookie());
    networks.end_optin(second).unwrap();
    assert!(networks.prims().holders.is_empty());
}

/// The stage's check on a `--private-network` namespace that got the dead
/// fetch namespace's inode: it passes, and the fetch namespace never does.
#[test]
fn a_private_network_on_the_fetch_namespace_s_inode_passes_the_stage() {
    let mut networks = Networks::new(Fake::default(), id());
    let fetch = networks.make_fetch().unwrap();
    let dead = fetch.cookie();
    let cut = networks.cut(fetch).unwrap();
    let rule = NetRule {
        fetch_cookie: cut.dead_cookie(),
        optin_cookie: None,
    };
    let fake = &mut networks.prims;
    let private = fake.namespace("nspawn --private-network");
    assert_eq!(fake.made[1].0, fake.made[0].0);
    assert_eq!(netcheck::check(&rule, private, &lo_only()), Ok(()));
    assert_eq!(
        netcheck::check(&rule, dead, &lo_only()),
        Err(NetCheckError::FetchNamespace)
    );
}

#[test]
fn the_same_namespace_again_refuses_the_optin_namespace() {
    let mut networks = Networks::new(Fake::default(), id());
    let fetch = networks.make_fetch().unwrap();
    let cookie = fetch.cookie();
    let cut = networks.cut(fetch).unwrap();
    networks.prims.reuse = Some(cookie);
    let refused = networks.make_optin(&cut, n(0)).unwrap_err();
    assert_eq!(refused.reason(), AurReason::NetworkSetup);
    assert!(!networks
        .prims()
        .calls
        .iter()
        .any(|call| call == &format!("pasta {}", optin_holder(0))));
    assert!(networks.prims().holders.is_empty());
}

#[test]
fn the_cut_of_another_build_refuses() {
    let other = BuildId::new(
        "fedcba9876543210fedcba9876543210"
            .parse::<TransactionId>()
            .unwrap(),
    )
    .unwrap();
    let mut networks = Networks::new(Fake::default(), id());
    let cut = NetworkCut::never_made(other.clone());
    assert!(networks.make_optin(&cut, n(0)).is_err());
    let foreign = FetchNetns::checked(other.clone(), NetnsCookie::of(7), ResolvConf::of(&other));
    assert!(networks.cut(foreign).is_err());
    assert!(networks.prims().calls.is_empty());
}

#[test]
fn clean_stops_and_removes_everything() {
    let mut networks = Networks::new(Fake::default(), id());
    let _fetch = networks.make_fetch().unwrap();
    assert!(networks.clean().is_empty());
    assert_eq!(networks.prims().running, 0);
    assert!(networks.prims().holders.is_empty());
    // Twice is harmless.
    assert!(networks.clean().is_empty());
}

/// The host the fake reads after `host_networks`'s first answer: a new
/// global /64 (a renumbered or new link), and the listing of its table.
fn renumbered() -> (HostDump, Vec<u8>) {
    let mut host = table::tests::host();
    let mut addr = host.addrs[5].clone();
    let new: std::net::IpAddr = "2a01:e0a:9:9::5".parse().unwrap();
    addr.address = Some(new);
    addr.local = Some(new);
    host.addrs.push(addr);
    let mut listing = table::tests::listing();
    let i = listing["nftables"]
        .as_array()
        .unwrap()
        .iter()
        .position(|item| item["set"]["name"] == "blocked6")
        .unwrap();
    listing["nftables"][i]["set"]["elem"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({"prefix": {"addr": "2a01:e0a:9:9::", "len": 64}}));
    (host, serde_json::to_vec(&listing).unwrap())
}

#[test]
fn a_refresh_with_the_same_host_loads_nothing() {
    let mut networks = Networks::new(Fake::default(), id());
    let fetch = networks.make_fetch().unwrap();
    networks.refresh(&fetch).unwrap();
    networks.refresh(&fetch).unwrap();
    let h = fetch_holder();
    assert_eq!(
        networks.prims().calls[8..],
        [
            format!("alive {h}"),
            "host".into(),
            format!("alive {h}"),
            "host".into()
        ]
    );
}

#[test]
fn a_refresh_after_the_host_changed_replaces_the_table_and_reads_it_back() {
    let mut networks = Networks::new(Fake::default(), id());
    let fetch = networks.make_fetch().unwrap();
    let (host, listing) = renumbered();
    networks.prims.host = Some(host);
    networks.prims.listing = Some(listing);
    networks.refresh(&fetch).unwrap();
    let h = fetch_holder();
    assert_eq!(
        networks.prims().calls[8..],
        [
            format!("alive {h}"),
            "host".to_string(),
            format!("reload {h}")
        ]
    );
    // Loaded and kept: the next refresh with that host loads nothing.
    networks.refresh(&fetch).unwrap();
    assert_eq!(networks.prims().calls.len(), 13);
    assert_eq!(networks.prims().running, 1);
}

#[test]
fn a_refresh_whose_table_reads_back_wrong_or_fails_refuses() {
    for fail in ["listing", "host", "rules"] {
        let mut networks = Networks::new(Fake::default(), id());
        let fetch = networks.make_fetch().unwrap();
        let (host, _) = renumbered();
        networks.prims.host = Some(host);
        if fail == "listing" {
            // The old table's listing: the new one did not load.
        } else {
            networks.prims.fail.insert(fail);
        }
        let refused = networks.refresh(&fetch).unwrap_err();
        assert_eq!(refused.reason(), AurReason::NetworkSetup, "{fail}");
        // Nothing kept: the next refresh tries again.
        networks.prims.fail.clear();
        assert!(networks.refresh(&fetch).is_err(), "{fail}");
    }
}

#[test]
fn a_refresh_of_another_build_or_after_the_cut_refuses() {
    let other = BuildId::new(
        "fedcba9876543210fedcba9876543210"
            .parse::<TransactionId>()
            .unwrap(),
    )
    .unwrap();
    let mut networks = Networks::new(Fake::default(), id());
    let fetch = networks.make_fetch().unwrap();
    assert!(networks
        .refresh(&FetchNetns::checked(
            other.clone(),
            fetch.cookie(),
            ResolvConf::of(&other)
        ))
        .is_err());
    assert_eq!(networks.prims().calls.len(), 8);
    let copy = FetchNetns::checked(id(), fetch.cookie(), fetch.resolv().clone());
    networks.cut(fetch).unwrap();
    assert!(networks.refresh(&copy).is_err());
}

/// The resolvers' file is there once a namespace's proof is: the fetch
/// writes it, an opt-in after it finds it as written, and one already
/// there with another text refuses the namespace, undone.
#[test]
fn the_resolvers_file_is_written_before_the_proof_and_never_rewritten() {
    let scratch = crate::test_support::Scratch::new("netns-resolv");
    let at = scratch.path().join("resolv.conf");
    let fake = Fake {
        run: Some(scratch.path().to_owned()),
        ..Fake::default()
    };
    let mut networks = Networks::new(fake, id());
    let fetch = networks.make_fetch().unwrap();
    assert_eq!(
        std::fs::read(&at).unwrap(),
        crate::helper::aur::net::resolv::RESOLV_CONF.as_bytes()
    );
    let cut = networks.cut(fetch).unwrap();
    let optin = networks.make_optin(&cut, n(0)).unwrap();
    networks.end_optin(optin).unwrap();

    std::fs::write(&at, "nameserver 10.0.0.1\n").unwrap();
    let refused = networks.make_optin(&cut, n(1)).unwrap_err();
    assert_eq!(refused.reason(), AurReason::NetworkSetup);
    assert_eq!(std::fs::read(&at).unwrap(), b"nameserver 10.0.0.1\n");
    assert!(networks.prims().holders.is_empty());
    assert_eq!(networks.prims().running, 0);
}

/// Every run folder path a fetch or ticked build argv names (its
/// namespace, its resolvers) is there once the proof the argv takes is.
/// The others are named here: the stage program (the package's), the
/// stage plan (the runner writes it right before the run), the build's
/// own folders (B2's); any other bind fails the test.
#[test]
fn every_run_folder_path_a_networked_argv_names_exists_once_its_proof_does() {
    use crate::helper::aur::build::container::{self, BuildNetwork};
    use crate::helper::aur::build::limits::Limits;
    use crate::helper::aur::build::paths;
    use crate::helper::aur::build::step::Step;

    let scratch = crate::test_support::Scratch::new("netns-binds");
    let fake = Fake {
        run: Some(scratch.path().to_owned()),
        ..Fake::default()
    };
    let mut networks = Networks::new(fake, id());
    let limits = Limits::compute(16 << 30, 8).unwrap();
    let node = n(0);
    let made_before = [
        paths::STAGE_PROGRAM.to_string(),
        paths::recipe(&id(), node),
        paths::src(&id(), node),
        paths::built(&id()),
    ];
    let in_run = |argv: &[String], step: Step| -> Vec<String> {
        let mut named = Vec::new();
        for arg in argv {
            let path = if let Some(bind) = arg
                .strip_prefix("--bind-ro=")
                .or_else(|| arg.strip_prefix("--bind="))
            {
                bind.split(':').next().unwrap()
            } else if let Some(path) = arg.strip_prefix("--network-namespace-path=") {
                path
            } else {
                continue;
            };
            if made_before.iter().any(|known| known == path)
                || path == paths::stage_plan(&id(), step)
            {
                continue;
            }
            let file = networks_run(&scratch, path);
            assert!(file.exists(), "{path} is not there");
            named.push(path.to_string());
        }
        named
    };
    let fetch = networks.make_fetch().unwrap();
    let argv = container::fetch(&fetch, node, limits).to_vec();
    let run = paths::run(&id());
    assert_eq!(
        in_run(&argv, Step::Fetch(node)),
        [format!("{run}/fetch.netns"), format!("{run}/resolv.conf")]
    );
    let cut = networks.cut(fetch).unwrap();
    let optin = networks.make_optin(&cut, node).unwrap();
    let argv = container::build(&cut, node, limits, BuildNetwork::Optin(&optin), true)
        .unwrap()
        .to_vec();
    assert_eq!(
        in_run(&argv, Step::Build(node)),
        [format!("{run}/optin-0.netns"), format!("{run}/resolv.conf")]
    );
    networks.end_optin(optin).unwrap();
}

/// `path`, which must be in the build's run folder, in the test's.
fn networks_run(scratch: &crate::test_support::Scratch, path: &str) -> std::path::PathBuf {
    let rel = path
        .strip_prefix(&format!("/run/hyprnux-store/{I}/"))
        .unwrap_or_else(|| panic!("{path}: a bind this test does not know"));
    scratch.path().join(rel)
}

/// pasta's link is waited for: a dump after each change, and
/// only once it is up is pasta's liveness read and the namespace handed
/// out.
#[test]
fn the_namespace_is_handed_out_only_once_pasta_s_link_is_up() {
    let fake = Fake {
        changes_before_ready: 2,
        ..Fake::default()
    };
    let mut networks = Networks::new(fake, id());
    networks.make_fetch().unwrap();
    let h = fetch_holder();
    assert_eq!(
        networks.prims().calls[3..],
        [
            format!("pasta {h}"),
            format!("watch {h}"),
            format!("dump {h}"),
            format!("wait {h}"),
            format!("dump {h}"),
            format!("wait {h}"),
            format!("dump {h}"),
            format!("alive {h}"),
            "resolv".into(),
        ]
    );
}

/// A pasta that ends before its link is up, a link not up in time, or a
/// pasta gone once it is: each refuses (`network_setup`), pasta stopped
/// and the holders removed, and no proof is handed out (pasta
/// died 4 ms after its start, and the fetch ran offline).
#[test]
fn a_dead_or_late_pasta_refuses_the_namespace() {
    let dies = Fake {
        changes_before_ready: 1,
        pasta_dies: true,
        ..Fake::default()
    };
    let stalls = Fake {
        changes_before_ready: 1,
        stall: true,
        ..Fake::default()
    };
    let gone = Fake {
        dead: true,
        ..Fake::default()
    };
    for (name, fake) in [("dies", dies), ("stalls", stalls), ("gone", gone)] {
        let mut networks = Networks::new(fake, id());
        let refused = networks.make_fetch().unwrap_err();
        assert_eq!(refused.reason(), AurReason::NetworkSetup, "{name}");
        let prims = networks.prims();
        assert_eq!(prims.running, 0, "{name}");
        assert!(prims.holders.is_empty(), "{name}");
        assert!(!prims.calls.iter().any(|call| call == "resolv"), "{name}");
        let h = fetch_holder();
        assert_eq!(
            prims.calls[prims.calls.len() - 2..],
            [format!("stop {h}"), format!("remove {h}")],
            "{name}"
        );
    }
}

/// Before each `Fetch`, a pasta gone since refuses before anything else.
#[test]
fn a_refresh_with_pasta_gone_refuses() {
    let mut networks = Networks::new(Fake::default(), id());
    let fetch = networks.make_fetch().unwrap();
    networks.prims.dead = true;
    let refused = networks.refresh(&fetch).unwrap_err();
    assert_eq!(refused.reason(), AurReason::NetworkSetup);
    assert_eq!(
        networks.prims().calls[8..],
        [format!("alive {}", fetch_holder())]
    );
}
