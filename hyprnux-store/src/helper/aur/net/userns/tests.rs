use std::os::fd::AsFd;
use std::path::Path;

use super::*;

const OWN: NsId = (4, 4_026_531_837);
const HOST_NET: NsId = (4, 4_026_531_840);
const AURNET: u32 = 968;

/// What the namespaces of a build look like when they pass.
fn good() -> NsFacts {
    NsFacts {
        userns: (4, 4_026_532_900),
        userns_type: libc::CLONE_NEWUSER,
        owner_uid: AURNET,
        parent: OWN,
        netns: (4, 4_026_532_901),
        netns_type: libc::CLONE_NEWNET,
        netns_owner: (4, 4_026_532_900),
    }
}

#[test]
fn namespaces_owned_as_the_rule_says_pass() {
    assert_eq!(check(&good(), AURNET, OWN, HOST_NET), Ok(()));
}

/// The user namespace must be pasta's account's: any other owner (root's,
/// the checker's) refuses before pasta starts.
#[test]
fn a_user_namespace_of_another_owner_refuses() {
    for owner in [0, 961, 1000] {
        let facts = NsFacts {
            owner_uid: owner,
            ..good()
        };
        assert_eq!(
            check(&facts, AURNET, OWN, HOST_NET),
            Err(NotOwned::Owner(owner, AURNET))
        );
    }
}

#[test]
fn any_other_ownership_refuses() {
    let at = |change: fn(&mut NsFacts)| {
        let mut facts = good();
        change(&mut facts);
        check(&facts, AURNET, OWN, HOST_NET)
    };
    // The helper's own user namespace, or a grandchild of it.
    assert_eq!(
        at(|facts| {
            facts.userns = OWN;
            facts.netns_owner = OWN;
        }),
        Err(NotOwned::OwnUserns)
    );
    assert_eq!(
        at(|facts| facts.parent = (4, 4_026_532_800)),
        Err(NotOwned::Parent)
    );
    // A network namespace another user namespace owns: the host's, or a
    // sibling's.
    assert_eq!(
        at(|facts| facts.netns_owner = OWN),
        Err(NotOwned::NetnsOwner)
    );
    assert_eq!(
        at(|facts| facts.netns_owner = (4, 4_026_532_902)),
        Err(NotOwned::NetnsOwner)
    );
    assert_eq!(at(|facts| facts.netns = HOST_NET), Err(NotOwned::HostNetns));
    // Holders that hold another kind of namespace.
    assert_eq!(
        at(|facts| facts.userns_type = libc::CLONE_NEWNET),
        Err(NotOwned::NotUserns)
    );
    assert_eq!(
        at(|facts| facts.netns_type = libc::CLONE_NEWUSER),
        Err(NotOwned::NotNetns)
    );
}

/// The process's own namespaces never pass: the initial user namespace
/// has no parent to name (`EPERM`), so their facts cannot even be read.
#[test]
fn the_host_s_own_namespaces_never_pass() {
    let user = std::fs::File::open("/proc/self/ns/user").unwrap();
    let net = std::fs::File::open("/proc/thread-self/ns/net").unwrap();
    match facts(user.as_fd(), net.as_fd()) {
        Err(_) => {}
        Ok(read) => assert!(
            check(
                &read,
                AURNET,
                own_userns().unwrap(),
                id_at(Path::new("/proc/thread-self/ns/net")).unwrap()
            )
            .is_err(),
            "{read:?}"
        ),
    }
}

#[test]
fn a_map_reads_back_as_exactly_one_line() {
    assert!(map_is("         0        968          1\n", 968));
    assert!(map_is("0 968 1", 968));
    for read in [
        "",
        "         0        968          2\n",
        "         0        961          1\n",
        "         1        968          1\n",
        "         0        968          1\n         1        969          1\n",
        "0 968",
    ] {
        assert!(!map_is(read, 968), "{read:?}");
    }
}

/// The maker for real, as this test's own account, which needs no
/// privilege (unprivileged user namespaces): the user namespace it makes
/// is mapped `0 <me> 1` with `setgroups` `deny`, owned by this account, a
/// child of this process's, and owns the network namespace, which is not
/// this process's; [`check`] passes it for this account and refuses it for
/// pasta's. The real helper binds them where this test opens them.
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "needs unprivileged user namespaces, which a package build may lack: run by the \
              gate's namespace step"
)]
fn the_netns_maker_makes_namespaces_its_account_owns() {
    let base = crate::test_support::Scratch::new("userns-maker");
    let to = base.path().join("usr/bin/unshare");
    std::fs::create_dir_all(to.parent().unwrap()).unwrap();
    // A hard link, so no test holds the stand-in open for writing.
    crate::test_support::place_fixture(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fake-unshare"),
        &to,
    );
    std::fs::create_dir(base.path().join("fake")).unwrap();
    let exec = Exec::stand_in(base.path());
    let me = RunAs {
        uid: rustix::process::getuid().as_raw(),
        gid: rustix::process::getgid().as_raw(),
    };
    let mut maps = (String::new(), String::new(), String::new());
    let (userns, netns) = make(&exec, me, |pid| {
        let read = |name: &str| std::fs::read_to_string(format!("/proc/{pid}/{name}")).unwrap();
        maps = (read("setgroups"), read("uid_map"), read("gid_map"));
        let open = |name: &str| {
            std::fs::File::open(format!("/proc/{pid}/ns/{name}")).map_err(|why| why.to_string())
        };
        Ok((open("user")?, open("net")?))
    })
    .unwrap();
    assert_eq!(maps.0.trim_end(), "deny");
    assert!(map_is(&maps.1, me.uid), "{:?}", maps.1);
    assert!(map_is(&maps.2, me.gid), "{:?}", maps.2);
    let read = facts(userns.as_fd(), netns.as_fd()).unwrap();
    let own = own_userns().unwrap();
    let host = id_at(Path::new("/proc/thread-self/ns/net")).unwrap();
    assert_eq!(read.owner_uid, me.uid);
    assert_eq!(check(&read, me.uid, own, host), Ok(()));
    // pasta's account owns no namespace this test made.
    assert_eq!(
        check(&read, me.uid + 1, own, host),
        Err(NotOwned::Owner(me.uid, me.uid + 1))
    );
}

/// A maker that ends before it answers refuses, and says why.
#[test]
fn a_maker_that_ends_at_once_refuses() {
    let base = crate::test_support::Scratch::new("userns-maker-ends");
    let to = base.path().join("usr/bin/unshare");
    std::fs::create_dir_all(to.parent().unwrap()).unwrap();
    crate::test_support::place_fixture(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fake-unshare"),
        &to,
    );
    // No scenario folder: the stand-in exits 64 at once.
    let exec = Exec::stand_in(base.path());
    let me = RunAs {
        uid: rustix::process::getuid().as_raw(),
        gid: rustix::process::getgid().as_raw(),
    };
    let mut kept = false;
    let refused = make(&exec, me, |_| {
        kept = true;
        Ok(())
    })
    .unwrap_err();
    assert!(refused.contains("ended"), "{refused}");
    assert!(!kept);
}
