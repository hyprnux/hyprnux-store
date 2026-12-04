//! B6 on the bench: the plan and argv `Fetch(n)` gets, what it hands on,
//! the pins `build_plan` shows, and every refusal before or after the run.

use std::collections::BTreeMap;

use super::super::shared::{AnnouncedSource, FetchedNode};
use super::super::testing::*;
use super::*;
use crate::helper::aur::build::checks::fake::FakeChecks;
use crate::helper::aur::build::runner::fake::{FakeContainers, Scripted};
use crate::helper::aur::build::step::Step;
use crate::helper::aur::net::netlink::NetnsCookie;
use crate::helper::aur::net::resolv::ResolvConf;
use crate::ident::{GitObjectId, Sha256Hex};
use crate::url::PublicUrl;

const COMMIT: &str = "1111111111111111111111111111111111111111";
const OTHER: &str = "3333333333333333333333333333333333333333";
const TREE: &str = "2222222222222222222222222222222222222222";

fn n(index: usize) -> NodeIndex {
    NodeIndex::new(index).unwrap()
}

fn url(text: &str) -> PublicUrl {
    PublicUrl::try_from(text.to_string()).unwrap()
}

fn sha(byte: u8) -> Sha256Hex {
    Sha256Hex::from_bytes([byte; 32])
}

fn object(text: &str) -> GitObjectId {
    text.parse().unwrap()
}

/// A local patch (0), a download with its sha256 (1), a git source on a
/// tag (2) and a download with no usable sum (3).
fn announced() -> Announced {
    let source = |index, kind| AnnouncedSource { index, kind };
    Announced {
        base: "foo".parse().unwrap(),
        version: "1-1".parse().unwrap(),
        pkgnames: vec!["foo".parse().unwrap()],
        sources: vec![
            source(
                0,
                AnnouncedKind::Local {
                    name: "foo.patch".parse().unwrap(),
                },
            ),
            source(
                1,
                AnnouncedKind::File {
                    name: "foo-1.tar.gz".parse().unwrap(),
                    url: url("https://example.org/foo-1.tar.gz"),
                    sum: Some(SourceSum::Sha256([7; 32])),
                },
            ),
            source(
                2,
                AnnouncedKind::Git {
                    name: "foo".parse().unwrap(),
                    url: url("https://example.org/foo.git"),
                    fragment: GitRef::Tag("v1".parse().unwrap()),
                },
            ),
            source(
                3,
                AnnouncedKind::File {
                    name: "data.bin".parse().unwrap(),
                    url: url("https://example.org/data.bin"),
                    sum: None,
                },
            ),
        ],
        needs: vec![],
        fetchers: vec![],
        builds_here: true,
        installs: vec![],
    }
}

/// What the scripted `Fetch(0)` copied out for [`announced`].
fn fetched() -> Vec<Fetched> {
    vec![
        Fetched::File {
            index: 1,
            bytes: 10,
            sha256: sha(7),
        },
        Fetched::Git {
            index: 2,
            bundle_sha256: sha(8),
            bundle_bytes: 20,
            commit: object(COMMIT),
            tree: object(TREE),
        },
        Fetched::File {
            index: 3,
            bytes: 30,
            sha256: sha(9),
        },
    ]
}

fn netns(host_id: &crate::helper::aur::build::step::BuildId) -> FetchNetns {
    FetchNetns::checked(host_id.clone(), NetnsCookie::of(7), ResolvConf::of(host_id))
}

#[test]
fn a_fetch_runs_its_plan_in_the_fetch_namespace_and_hands_on_its_copies() {
    let script = Scripted {
        files: vec![("foo-1.tar.gz".into(), b"tarball".to_vec())],
        ..Scripted::ends(Step::Fetch(n(0)), Ok(Some(Collected::Fetch(fetched()))))
    };
    let containers = FakeContainers::new([script]);
    let log = containers.log();
    let ((ended, argv, fetched_node, copy), _) = with_host(
        "aur-fetch-runs",
        &[node()],
        b"",
        containers,
        FakeChecks::default(),
        |host| {
            let netns = netns(&host.id);
            let ended = host.fetch_step(&netns, n(0), &announced());
            let argv = container::fetch(&netns, n(0), host.limits).to_vec();
            let src = host.folders_made().unwrap().work().path().join("src/0");
            let copy = std::fs::read(src.join("foo-1.tar.gz")).ok();
            (ended, argv, host.steps.fetched.get(&0).cloned(), copy)
        },
    );
    assert_eq!(ended, Ok(()));
    let ran = log.borrow();
    assert_eq!(ran.len(), 1);
    assert_eq!(ran[0].argv, argv);
    let item = |index, text: &str, git| FetchItem {
        index,
        url: HttpsUrl::try_from(text.to_string()).unwrap(),
        git,
    };
    assert_eq!(
        ran[0].plan,
        StagePlan::Fetch(FetchPlan {
            sources: vec![
                item(1, "https://example.org/foo-1.tar.gz", None),
                item(
                    2,
                    "https://example.org/foo.git",
                    Some(GitRef::Tag("v1".parse().unwrap()))
                ),
                item(3, "https://example.org/data.bin", None),
            ]
        })
    );
    assert_eq!(fetched_node, Some(FetchedNode { sources: fetched() }));
    // The export's folder is the work folder's `src/0`.
    assert_eq!(copy.as_deref(), Some(&b"tarball"[..]));
}

/// The export checks what `Fetch(n)` exported against these: the recipe's
/// sum, `None` for the one root pins, and the git sources.
#[test]
fn the_export_expects_each_remote_source_with_its_sum_or_none() {
    let (items, expect) = fetch_plan(n(0), &announced()).unwrap();
    assert_eq!(items.len(), 3);
    let file = |index, name: &str, sum| FetchSource {
        index,
        kind: FetchKind::File {
            name: name.parse().unwrap(),
            sum,
        },
    };
    assert_eq!(
        expect,
        [
            file(1, "foo-1.tar.gz", Some(SourceSum::Sha256([7; 32]))),
            FetchSource {
                index: 2,
                kind: FetchKind::Git
            },
            file(3, "data.bin", None),
        ]
    );
}

#[test]
fn a_failed_fetch_hands_nothing_on() {
    let failed = Stop::refused(AurRefusalCode::BuildFailed, Some(AurReason::FetchFailed));
    let containers = FakeContainers::new([Scripted::ends(Step::Fetch(n(0)), Err(failed.clone()))]);
    let ((ended, fetched), _) = with_host(
        "aur-fetch-fails",
        &[node()],
        b"",
        containers,
        FakeChecks::default(),
        |host| {
            let ended = host.fetch_step(&netns(&host.id), n(0), &announced());
            (ended, host.steps.fetched.clone())
        },
    );
    assert_eq!(ended, Err(failed));
    assert!(fetched.is_empty());
}

#[test]
fn an_export_of_other_sources_refuses() {
    let mut other = fetched();
    other.pop();
    let containers = FakeContainers::new([Scripted::ends(
        Step::Fetch(n(0)),
        Ok(Some(Collected::Fetch(other))),
    )]);
    let ((ended, fetched), _) = with_host(
        "aur-fetch-other",
        &[node()],
        b"",
        containers,
        FakeChecks::default(),
        |host| {
            let ended = host.fetch_step(&netns(&host.id), n(0), &announced());
            (ended, host.steps.fetched.clone())
        },
    );
    assert!(matches!(ended, Err(Stop::Internal(_))), "{ended:?}");
    assert!(fetched.is_empty());
}

/// `#commit=`: the commit fetched must be that one.
#[test]
fn a_commit_fragment_must_be_the_commit_fetched() {
    for (fetched_commit, pinned) in [(COMMIT, true), (OTHER, false)] {
        let mut sources = announced();
        sources.sources[2].kind = AnnouncedKind::Git {
            name: "foo".parse().unwrap(),
            url: url("https://example.org/foo.git"),
            fragment: GitRef::Commit(object(COMMIT)),
        };
        let mut got = fetched();
        if let Fetched::Git { commit, .. } = &mut got[1] {
            *commit = object(fetched_commit);
        }
        let containers = FakeContainers::new([Scripted::ends(
            Step::Fetch(n(0)),
            Ok(Some(Collected::Fetch(got))),
        )]);
        let ((ended, kept), _) = with_host(
            "aur-fetch-commit",
            &[node()],
            b"",
            containers,
            FakeChecks::default(),
            |host| {
                let ended = host.fetch_step(&netns(&host.id), n(0), &sources);
                (ended, host.steps.fetched.contains_key(&0))
            },
        );
        if pinned {
            assert_eq!(ended, Ok(()));
            assert!(kept);
            continue;
        }
        let Err(Stop::Refused(refusal)) = ended else {
            panic!("{ended:?}");
        };
        assert_eq!(refusal.code, AurRefusalCode::BuildFailed);
        assert_eq!(refusal.detail.reason, Some(AurReason::GitPinMismatch));
        assert_eq!(refusal.detail.source, Some(2));
        assert!(!kept);
    }
}

#[test]
fn a_node_is_fetched_once_and_only_when_it_fetches() {
    let containers = FakeContainers::default();
    let log = containers.log();
    let ((twice, nothing), _) = with_host(
        "aur-fetch-once",
        &[node()],
        b"",
        containers,
        FakeChecks::default(),
        |host| {
            host.steps
                .fetched
                .insert(0, FetchedNode { sources: vec![] });
            let twice = host.fetch_step(&netns(&host.id), n(0), &announced());
            host.steps.fetched.clear();
            let mut local = announced();
            local.sources.truncate(1);
            let nothing = host.fetch_step(&netns(&host.id), n(0), &local);
            (twice, nothing)
        },
    );
    assert!(matches!(twice, Err(Stop::Internal(_))), "{twice:?}");
    assert!(matches!(nothing, Err(Stop::Internal(_))), "{nothing:?}");
    assert!(log.borrow().is_empty());
}

/// The build's 4 GiB of sources, across its nodes.
#[test]
fn the_sources_budget_is_what_the_earlier_nodes_left() {
    let node = |bytes| FetchedNode {
        sources: vec![Fetched::File {
            index: 0,
            bytes,
            sha256: sha(1),
        }],
    };
    let mut nodes = BTreeMap::new();
    assert_eq!(budget_left(&nodes), Ok(SOURCES_TOTAL_MAX));
    nodes.insert(0, node(1 << 30));
    nodes.insert(1, FetchedNode { sources: fetched() });
    assert_eq!(budget_left(&nodes), Ok(SOURCES_TOTAL_MAX - (1 << 30) - 60));
    nodes.insert(2, node(3 << 30));
    assert!(matches!(budget_left(&nodes), Err(Stop::Internal(_))));
}

/// A download with no usable sum is pinned by root's sha256 of
/// the bytes fetched; the others keep the recipe's sum; git sources carry
/// their commit and tree.
#[test]
fn build_plan_pins_a_download_with_no_usable_sum() {
    let node = FetchedNode { sources: fetched() };
    let (files, git) = planned(&announced(), Some(&node)).unwrap();
    assert_eq!(
        files,
        [
            PlannedSource {
                file: "foo-1.tar.gz".parse().unwrap(),
                url: url("https://example.org/foo-1.tar.gz"),
                sum: SourceSum::Sha256([7; 32]),
                bytes: 10,
                pinned: false,
            },
            PlannedSource {
                file: "data.bin".parse().unwrap(),
                url: url("https://example.org/data.bin"),
                sum: SourceSum::Sha256([9; 32]),
                bytes: 30,
                pinned: true,
            },
        ]
    );
    assert_eq!(
        git,
        [PlannedGit {
            name: "foo".parse().unwrap(),
            url: url("https://example.org/foo.git"),
            reference: GitRef::Tag("v1".parse().unwrap()),
            commit: object(COMMIT).into(),
            tree: object(TREE).into(),
            bundle_bytes: 20,
        }]
    );
    // A node with local sources only has no line and needs no fetch.
    let mut local = announced();
    local.sources.truncate(1);
    assert_eq!(planned(&local, None), Ok((vec![], vec![])));
}

#[test]
fn build_plan_refuses_a_source_that_was_not_fetched() {
    assert!(matches!(
        planned(&announced(), None),
        Err(Stop::Internal(_))
    ));
    let mut swapped = fetched();
    swapped.swap(0, 1);
    if let Fetched::Git { index, .. } = &mut swapped[0] {
        *index = 1;
    }
    if let Fetched::File { index, .. } = &mut swapped[1] {
        *index = 2;
    }
    let node = FetchedNode { sources: swapped };
    assert!(matches!(
        planned(&announced(), Some(&node)),
        Err(Stop::Internal(_))
    ));
}
