//! B12 on the bench, the steps before it pre-filled.

use super::super::shared::{BuiltNode, Confirmed};
use super::super::testing::*;
use super::*;
use crate::helper::aur::build::checks::fake::FakeChecks;
use crate::helper::aur::build::runner::fake::FakeContainers;
use crate::helper::aur::protocol::{BaseTree, BuildPlan, NodeIndex, PackageSummary, PlannedNode};
use crate::ident::Sha256Hex;

fn at(index: usize) -> NodeIndex {
    NodeIndex::new(index).unwrap()
}

fn package(node: usize, name: &str) -> BuiltPackage {
    BuiltPackage {
        node: at(node),
        name: name.parse().unwrap(),
        version: "1-1".parse().unwrap(),
        file: format!("{name}-1-1-x86_64.pkg.tar.zst").parse().unwrap(),
        sha256: Sha256Hex::from_bytes([node as u8; 32]),
        size: 100,
        summary: PackageSummary {
            install_script: None,
            setid_entries: 0,
            outside_usr: 0,
            systemd_units: 0,
            pacman_hooks: 0,
            entries: 3,
        },
    }
}

/// Node 1 built before node 0, as B11 builds deepest first.
fn built() -> Vec<BuiltNode> {
    vec![
        BuiltNode {
            node: at(1),
            packages: vec![package(1, "bar")],
        },
        BuiltNode {
            node: at(0),
            packages: vec![package(0, "foo"), package(0, "foo-docs")],
        },
    ]
}

fn confirmed() -> Confirmed {
    Confirmed {
        plan: BuildPlan {
            id: "0123456789abcdef0123456789abcdef".parse().unwrap(),
            nodes: Bounded::new(vec![PlannedNode {
                base: "foo".parse().unwrap(),
                version: "1-1".parse().unwrap(),
                pkgnames: Bounded::new(vec!["foo".parse().unwrap()]).unwrap(),
                repo_deps: Bounded::new(vec![]).unwrap(),
                aur_deps: Bounded::new(vec![]).unwrap(),
                sources: Bounded::new(vec![]).unwrap(),
                git: Bounded::new(vec![]).unwrap(),
                network: false,
                ignore_arch: false,
                fetchers: Bounded::new(vec![]).unwrap(),
            }])
            .unwrap(),
            fetched_bytes: 0,
            download_bytes: 0,
            base_tree: BaseTree::Current,
            resolvers: Bounded::new(vec![]).unwrap(),
        },
    }
}

/// `test` on a host with `confirmed` and `built` pre-filled.
fn on_host<T>(
    confirmed: Option<Confirmed>,
    built: Vec<BuiltNode>,
    test: impl FnOnce(&mut RealHost<'_, std::os::unix::net::UnixStream, Vec<u8>>) -> T,
) -> (T, Vec<AurHelperMessage>) {
    with_host(
        "aur-verb-built",
        &[node()],
        b"",
        FakeContainers::default(),
        FakeChecks::default(),
        |host| {
            host.steps.confirmed = confirmed;
            host.steps.built = built;
            test(host)
        },
    )
}

/// Every package, in build order, under the build's id.
#[test]
fn built_lists_every_package_in_build_order() {
    let (got, sent) = on_host(Some(confirmed()), built(), |host| host.built_message());
    let want = Built {
        id: "0123456789abcdef0123456789abcdef".parse().unwrap(),
        packages: Bounded::new(vec![
            package(1, "bar"),
            package(0, "foo"),
            package(0, "foo-docs"),
        ])
        .unwrap(),
    };
    assert_eq!(got, Ok(want));
    assert_eq!(sent, []);
}

/// No package at all, or one filed under another node than it says, is
/// not what a build exports.
#[test]
fn no_package_or_one_of_another_node_refuses() {
    let mut misfiled = built();
    misfiled[0].packages.push(package(0, "baz"));
    for built in [vec![], misfiled] {
        let (got, _) = on_host(Some(confirmed()), built, |host| host.built_message());
        assert_eq!(
            got,
            Err(Stop::refused(
                AurRefusalCode::BuildFailed,
                Some(AurReason::Export)
            ))
        );
    }
}

/// `build.json` comes first: while it is not written, `built` is not sent.
#[test]
fn built_is_not_sent_before_build_json() {
    let (ended, sent) = on_host(Some(confirmed()), built(), |host| host.built_step());
    assert!(ended.is_err(), "{ended:?}");
    assert_eq!(sent, []);
}

/// Never a `built` for a plan nobody confirmed.
#[test]
fn no_built_without_a_confirm() {
    let (ended, sent) = on_host(None, built(), |host| host.built_step());
    assert!(matches!(ended, Err(Stop::Internal(_))), "{ended:?}");
    assert_eq!(sent, []);
}
