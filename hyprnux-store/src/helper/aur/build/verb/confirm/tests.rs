//! B9's plan and B10's confirm on the bench, the steps before them
//! pre-filled.

use std::os::unix::net::UnixStream;

use super::super::shared::{
    Announced, AnnouncedSource, Evaluated, FetchedNode, Resolved, ResolvedNode,
};
use super::super::testing::*;
use super::*;
use crate::helper::aur::build::checks::fake::FakeChecks;
use crate::helper::aur::build::lifecycle::Host;
use crate::helper::aur::build::runner::fake::FakeContainers;
use crate::helper::aur::protocol::{AurClientHello, Fetcher, NodeIndex, RepoDep};
use crate::helper::protocol::{HashAnswer, LineReader, NoFields};
use crate::ident::{GitObjectId, GitRef};
use crate::url::PublicUrl;

fn url(text: &str) -> PublicUrl {
    PublicUrl::try_from(text.to_string()).unwrap()
}

fn sha(byte: u8) -> Sha256Hex {
    Sha256Hex::from_bytes([byte; 32])
}

fn git_id(byte: u8) -> GitObjectId {
    GitObjectId::Sha1([byte; 20])
}

/// A recipe file, a download with no usable sum (index 1), one with its
/// sha256 (index 2), and a git repository (index 3).
fn announced() -> Announced {
    let kinds = [
        AnnouncedKind::Local {
            name: "foo.patch".parse().unwrap(),
        },
        AnnouncedKind::File {
            name: "foo-1.tar.gz".parse().unwrap(),
            url: url("https://example.org/foo-1.tar.gz"),
            sum: None,
        },
        AnnouncedKind::File {
            name: "bar-2.tar.gz".parse().unwrap(),
            url: url("https://example.org/bar-2.tar.gz"),
            sum: Some(SourceSum::Sha256([0xbb; 32])),
        },
        AnnouncedKind::Git {
            name: "foo".parse().unwrap(),
            url: url("https://example.org/foo.git"),
            fragment: GitRef::Default,
        },
    ];
    Announced {
        base: "foo".parse().unwrap(),
        version: "1-1".parse().unwrap(),
        pkgnames: vec!["foo".parse().unwrap()],
        sources: kinds
            .into_iter()
            .enumerate()
            .map(|(index, kind)| AnnouncedSource { index, kind })
            .collect(),
        needs: vec![],
        fetchers: vec![],
        builds_here: true,
        installs: vec![],
    }
}

/// What makepkg read: another version, two packages, a fetcher.
fn evaluated() -> Evaluated {
    Evaluated {
        srcinfo: Announced {
            version: "1.r5.abc-1".parse().unwrap(),
            pkgnames: vec!["foo".parse().unwrap(), "foo-docs".parse().unwrap()],
            fetchers: vec![Fetcher::Cargo],
            ..announced()
        },
    }
}

fn fetched() -> Vec<Fetched> {
    vec![
        Fetched::File {
            index: 1,
            bytes: 10,
            sha256: sha(0xaa),
        },
        Fetched::File {
            index: 2,
            bytes: 20,
            sha256: sha(0xbb),
        },
        Fetched::Git {
            index: 3,
            bundle_sha256: sha(0xcc),
            bundle_bytes: 30,
            commit: git_id(0xc0),
            tree: git_id(0x70),
        },
    ]
}

fn glibc() -> RepoDep {
    RepoDep {
        repo: "core".parse().unwrap(),
        name: "glibc".parse().unwrap(),
        version: "2.40-1".parse().unwrap(),
    }
}

/// B5 to B9 done for [`node`], as their step files leave them.
fn fill<F: AsFd, W: Write>(host: &mut RealHost<'_, F, W>) {
    host.steps.announced.insert(0, announced());
    host.steps.evaluated.insert(0, evaluated());
    host.steps
        .fetched
        .insert(0, FetchedNode { sources: fetched() });
    host.steps.resolved = Some(Resolved {
        nodes: vec![ResolvedNode {
            repo_deps: vec![glibc()],
            prep: vec!["glibc".parse().unwrap()],
        }],
        download_bytes: 7,
    });
}

/// The plan [`fill`] gives, written out.
fn want_plan() -> BuildPlan {
    BuildPlan {
        id: "0123456789abcdef0123456789abcdef".parse().unwrap(),
        nodes: Bounded::new(vec![PlannedNode {
            base: "foo".parse().unwrap(),
            version: "1.r5.abc-1".parse().unwrap(),
            pkgnames: Bounded::new(vec!["foo".parse().unwrap(), "foo-docs".parse().unwrap()])
                .unwrap(),
            repo_deps: Bounded::new(vec![glibc()]).unwrap(),
            aur_deps: Bounded::new(vec![]).unwrap(),
            sources: Bounded::new(vec![
                PlannedSource {
                    file: "foo-1.tar.gz".parse().unwrap(),
                    url: url("https://example.org/foo-1.tar.gz"),
                    sum: SourceSum::Sha256([0xaa; 32]),
                    bytes: 10,
                    pinned: true,
                },
                PlannedSource {
                    file: "bar-2.tar.gz".parse().unwrap(),
                    url: url("https://example.org/bar-2.tar.gz"),
                    sum: SourceSum::Sha256([0xbb; 32]),
                    bytes: 20,
                    pinned: false,
                },
            ])
            .unwrap(),
            git: Bounded::new(vec![PlannedGit {
                name: "foo".parse().unwrap(),
                url: url("https://example.org/foo.git"),
                reference: GitRef::Default,
                commit: git_id(0xc0).into(),
                tree: git_id(0x70).into(),
                bundle_bytes: 30,
            }])
            .unwrap(),
            network: false,
            ignore_arch: false,
            fetchers: Bounded::new(vec![Fetcher::Cargo]).unwrap(),
        }])
        .unwrap(),
        fetched_bytes: 60,
        download_bytes: 7,
        base_tree: BaseTree::Updated,
        resolvers: Bounded::new(resolv::resolvers()).unwrap(),
    }
}

/// The sha256 of `plan`'s `build_plan` line, as the app computes it.
fn hash_of(plan: &BuildPlan) -> String {
    let mut line = wire::to_line(&AurHelperMessage::BuildPlan(plan.clone()));
    line.pop();
    crate::hex::hex(&Sha256::digest(&line))
}

fn confirm_line(hash: &str) -> Vec<u8> {
    wire::to_line(&AurClientMessage::Confirm(HashAnswer {
        hash: hash.to_string(),
    }))
}

/// `plan_step` on a host [`fill`]ed, then `change`d.
fn plan_with(
    change: impl FnOnce(&mut RealHost<'_, UnixStream, Vec<u8>>),
) -> Result<BuildPlan, Stop> {
    let (plan, sent) = with_host(
        "aur-verb-plan",
        &[node()],
        b"",
        FakeContainers::default(),
        FakeChecks::default(),
        |host| {
            fill(host);
            change(host);
            host.plan_step(BaseTree::Updated)
        },
    );
    assert_eq!(sent, []);
    plan
}

/// `confirm_within` on [`want_plan`] (or `sent`, when given) with `app`
/// written after the recipes: its end, whether it confirmed, the lines
/// sent.
fn confirm_with(
    app: &[u8],
    sent: Option<BuildPlan>,
    wait: Duration,
) -> (Result<(), Stop>, Option<Confirmed>, Vec<AurHelperMessage>) {
    let plan = sent.unwrap_or_else(want_plan);
    let ((ended, confirmed), sent) = with_host(
        "aur-verb-confirm",
        &[node()],
        app,
        FakeContainers::default(),
        FakeChecks::default(),
        |host| {
            let ended = host.confirm_within(&plan, wait);
            (ended, host.steps.confirmed.take())
        },
    );
    (ended, confirmed, sent)
}

fn source_refused(reason: AurReason, source: u32) -> Stop {
    Stop::Refused(Box::new(AurRefusal {
        code: AurRefusalCode::BuildCheck,
        detail: AurDetail {
            reason: Some(reason),
            node: Some(0),
            source: Some(source),
            base: Some("foo".parse().unwrap()),
            ..AurDetail::default()
        },
    }))
}

/// Every download with its size, the unsummed one pinned by root's sha256
/// and the summed one with the recipe's, the git pin, the evaluation's
/// names, the resolve's dependencies and bytes, and the resolvers.
#[test]
fn the_plan_shows_every_source_and_marks_the_pins() {
    assert_eq!(plan_with(|_| ()), Ok(want_plan()));
}

/// A source with no usable sum whose fetched copy is missing would build
/// from bytes nobody confirmed: refused, as is a git repository without
/// its pin and a copy of another kind than its source.
#[test]
fn a_source_without_its_fetched_copy_refuses() {
    for (drop, source) in [(1, 1), (3, 3)] {
        let got = plan_with(|host| {
            let node = host.steps.fetched.get_mut(&0).unwrap();
            node.sources.retain(|copy| match copy {
                Fetched::File { index, .. } | Fetched::Git { index, .. } => *index != drop,
            });
        });
        assert_eq!(got, Err(source_refused(AurReason::UnpinnedSource, source)));
    }
    let nothing_fetched = plan_with(|host| {
        host.steps.fetched.clear();
    });
    assert_eq!(
        nothing_fetched,
        Err(source_refused(AurReason::UnpinnedSource, 1))
    );
    let other_kind = plan_with(|host| {
        host.steps.fetched.get_mut(&0).unwrap().sources[0] = Fetched::Git {
            index: 1,
            bundle_sha256: sha(1),
            bundle_bytes: 1,
            commit: git_id(1),
            tree: git_id(2),
        };
    });
    assert_eq!(
        other_kind,
        Err(source_refused(AurReason::UnpinnedSource, 1))
    );
}

/// A fetched copy no source asked for, or one source fetched twice.
#[test]
fn a_fetched_copy_no_source_asked_for_refuses() {
    for index in [9, 2] {
        let got = plan_with(|host| {
            host.steps
                .fetched
                .get_mut(&0)
                .unwrap()
                .sources
                .push(Fetched::File {
                    index,
                    bytes: 1,
                    sha256: sha(0xbb),
                });
        });
        assert_eq!(got, Err(Stop::check(AurReason::SourcesMismatch)), "{index}");
    }
}

/// The plan never shows a recipe sha256 the checked bytes do not have.
#[test]
fn a_recipe_sha256_the_copy_does_not_have_refuses() {
    let got = plan_with(|host| {
        host.steps.fetched.get_mut(&0).unwrap().sources[1] = Fetched::File {
            index: 2,
            bytes: 20,
            sha256: sha(0xbc),
        };
    });
    assert_eq!(got, Err(source_refused(AurReason::SourceChecksum, 2)));
}

#[test]
fn evaluated_sources_other_than_the_fetched_ones_refuse() {
    let got = plan_with(|host| {
        let evaluated = host.steps.evaluated.get_mut(&0).unwrap();
        evaluated.srcinfo.sources.pop();
    });
    assert_eq!(got, Err(Stop::check(AurReason::SourcesMismatch)));
}

#[test]
fn a_step_missing_before_the_plan_is_internal() {
    type Gap = fn(&mut RealHost<'_, UnixStream, Vec<u8>>);
    let gaps: [Gap; 3] = [
        |host| host.steps.resolved = None,
        |host| {
            host.steps.announced.clear();
        },
        |host| {
            host.steps.evaluated.clear();
        },
    ];
    for gap in gaps {
        let got = plan_with(gap);
        assert!(matches!(got, Err(Stop::Internal(_))), "{got:?}");
    }
}

/// The confirm of the exact line sent: the host keeps the plan those bytes
/// read as, and sent that line alone.
#[test]
fn the_hash_of_the_line_sent_confirms() {
    let plan = want_plan();
    let app = confirm_line(&hash_of(&plan));
    let ((ended, confirmed, out), sent) = with_host(
        "aur-verb-confirm-ok",
        &[node()],
        &app,
        FakeContainers::default(),
        FakeChecks::default(),
        |host| {
            let ended = host.confirm_within(&plan, Duration::from_secs(5));
            (ended, host.steps.confirmed.take(), host.out.clone())
        },
    );
    assert_eq!(ended, Ok(()));
    assert_eq!(confirmed, Some(Confirmed { plan: plan.clone() }));
    assert_eq!(sent, [AurHelperMessage::BuildPlan(plan.clone())]);
    // The hash is of the bytes on the wire, newline left out.
    let line = out.strip_suffix(b"\n").unwrap();
    assert_eq!(crate::hex::hex(&Sha256::digest(line)), hash_of(&plan));
}

/// The app confirmed one plan; the host sent another, which differs only
/// in a pin, a pin's flag, the git commit, a size or a resolver: the hash
/// covers all of it, so nothing is confirmed.
#[test]
fn a_plan_changed_after_the_confirm_is_refused() {
    let confirmed_hash = hash_of(&want_plan());
    let changes: [fn(&mut PlannedNode); 4] = [
        |node| {
            let mut sources = node.sources.as_slice().to_vec();
            sources[0].sum = SourceSum::Sha256([0xab; 32]);
            node.sources = Bounded::new(sources).unwrap();
        },
        |node| {
            let mut sources = node.sources.as_slice().to_vec();
            sources[0].pinned = false;
            node.sources = Bounded::new(sources).unwrap();
        },
        |node| {
            let mut git = node.git.as_slice().to_vec();
            git[0].commit = git_id(0xc1).into();
            node.git = Bounded::new(git).unwrap();
        },
        |node| {
            let mut sources = node.sources.as_slice().to_vec();
            sources[1].bytes = 21;
            node.sources = Bounded::new(sources).unwrap();
        },
    ];
    let mut changed: Vec<BuildPlan> = changes
        .into_iter()
        .map(|change| {
            let mut plan = want_plan();
            let mut nodes = plan.nodes.into_vec();
            change(&mut nodes[0]);
            plan.nodes = Bounded::new(nodes).unwrap();
            plan
        })
        .collect();
    let mut fewer_resolvers = want_plan();
    fewer_resolvers.resolvers = Bounded::new(resolv::resolvers()[1..].to_vec()).unwrap();
    changed.push(fewer_resolvers);
    for plan in changed {
        assert_ne!(plan, want_plan());
        let (ended, confirmed, sent) = confirm_with(
            &confirm_line(&confirmed_hash),
            Some(plan.clone()),
            Duration::from_secs(5),
        );
        assert_eq!(ended, Err(Stop::refused(AurRefusalCode::Hash, None)));
        assert_eq!(confirmed, None);
        assert_eq!(sent, [AurHelperMessage::BuildPlan(plan)]);
    }
}

/// One line is read: a wrong hash first has no second try, and the hash
/// is 64 lowercase hex digits, nothing more.
#[test]
fn the_hash_is_compared_once_and_exactly() {
    let right = hash_of(&want_plan());
    let mut twice = confirm_line(&"0".repeat(64));
    twice.extend(confirm_line(&right));
    for app in [
        twice,
        confirm_line(&right.to_uppercase()),
        confirm_line(&format!("{right} ")),
        confirm_line(&right[..63]),
    ] {
        let (ended, confirmed, _) = confirm_with(&app, None, Duration::from_secs(5));
        assert_eq!(ended, Err(Stop::refused(AurRefusalCode::Hash, None)));
        assert_eq!(confirmed, None);
    }
}

/// Anything but `confirm` stops the build: `cancel` cancels, another
/// message or a line that is none refuses, and no line by the deadline
/// refuses `timeout`.
#[test]
fn anything_but_the_confirm_stops() {
    let hello = wire::to_line(&AurClientMessage::Hello(AurClientHello::current()));
    let cases = [
        (
            wire::to_line(&AurClientMessage::Cancel(NoFields {})),
            Stop::Cancelled,
        ),
        (
            hello,
            Stop::refused(AurRefusalCode::Protocol, Some(AurReason::UnexpectedMessage)),
        ),
        (
            b"{\"t\":\"confirm\"}\n".to_vec(),
            Stop::refused(AurRefusalCode::Protocol, Some(AurReason::BadMessage)),
        ),
        (
            b"\n".to_vec(),
            Stop::refused(AurRefusalCode::Protocol, Some(AurReason::BadMessage)),
        ),
        (vec![], Stop::refused(AurRefusalCode::Timeout, None)),
    ];
    for (app, want) in cases {
        let (ended, confirmed, sent) = confirm_with(&app, None, Duration::from_millis(200));
        assert_eq!(ended, Err(want));
        assert_eq!(confirmed, None);
        assert_eq!(sent, [AurHelperMessage::BuildPlan(want_plan())]);
    }
}

/// The app's end closed while the plan waited: cancelled.
#[test]
fn a_closed_app_cancels_the_confirm() {
    let (_scratch, root) = sandbox("aur-verb-confirm-eof", true);
    let (ours, mut theirs) = UnixStream::pair().unwrap();
    theirs.write_all(&recipe()).unwrap();
    theirs.shutdown(std::net::Shutdown::Write).unwrap();
    let (signals, _feed) = crate::helper::signals::Signals::by_hand().unwrap();
    let mut lines = LineReader::new(ours);
    let mut out = Vec::new();
    let nodes = [node()];
    let id = crate::helper::aur::build::step::BuildId::new(
        "0123456789abcdef0123456789abcdef".parse().unwrap(),
    )
    .unwrap();
    let mut host = RealHost::new(
        &mut lines,
        &mut out,
        signals.fd(),
        &root,
        &crate::process::Exec::Refuse,
        id,
        &nodes,
        CALLER,
        seams(plenty, FakeContainers::default()),
    );
    host.recipes().unwrap();
    let ended = host.confirm_within(&want_plan(), Duration::from_secs(5));
    assert_eq!(ended, Err(Stop::Cancelled));
    assert_eq!(host.steps.confirmed, None);
}

/// A plan that does not say what the request asked (another
/// `ignore_arch`, network, base, dependency list or build id) is never
/// sent for a confirm.
#[test]
fn a_plan_other_than_the_request_is_never_sent() {
    let changes: [fn(&mut BuildPlan); 5] = [
        |plan| with_node(plan, |node| node.ignore_arch = true),
        |plan| with_node(plan, |node| node.network = true),
        |plan| with_node(plan, |node| node.base = "bar".parse().unwrap()),
        |plan| {
            with_node(plan, |node| {
                node.aur_deps = Bounded::new(vec![NodeIndex::new(1).unwrap()]).unwrap();
            });
        },
        |plan| plan.id = "fedcba9876543210fedcba9876543210".parse().unwrap(),
    ];
    for change in changes {
        let mut plan = want_plan();
        change(&mut plan);
        let app = confirm_line(&hash_of(&plan));
        let (ended, confirmed, sent) = confirm_with(&app, Some(plan), Duration::from_secs(5));
        assert!(matches!(ended, Err(Stop::Internal(_))), "{ended:?}");
        assert_eq!(confirmed, None);
        assert_eq!(sent, []);
    }
}

/// The request asked for `ignore_arch`: the plan says so, and a confirm
/// of the plan without it is refused.
#[test]
fn the_plan_says_ignore_arch_and_the_hash_binds_it() {
    let mut asked = node();
    asked.ignore_arch = true;
    let mut plan = want_plan();
    with_node(&mut plan, |node| node.ignore_arch = true);
    let ((made, ended, confirmed), sent) = with_host(
        "aur-verb-confirm-arch",
        &[asked],
        &confirm_line(&hash_of(&want_plan())),
        FakeContainers::default(),
        FakeChecks::default(),
        |host| {
            fill(host);
            let made = host.plan_step(BaseTree::Updated);
            let ended = host.confirm_within(&plan, Duration::from_secs(5));
            (made, ended, host.steps.confirmed.take())
        },
    );
    assert_eq!(made, Ok(plan.clone()));
    assert_eq!(ended, Err(Stop::refused(AurRefusalCode::Hash, None)));
    assert_eq!(confirmed, None);
    assert_eq!(sent, [AurHelperMessage::BuildPlan(plan)]);
}

fn with_node(plan: &mut BuildPlan, change: impl FnOnce(&mut PlannedNode)) {
    let mut nodes = plan.nodes.as_slice().to_vec();
    change(&mut nodes[0]);
    plan.nodes = Bounded::new(nodes).unwrap();
}

/// B10 runs once: a second plan is never sent.
#[test]
fn a_confirmed_build_sends_no_second_plan() {
    let ((ended, out), sent) = with_host(
        "aur-verb-confirm-twice",
        &[node()],
        b"",
        FakeContainers::default(),
        FakeChecks::default(),
        |host| {
            host.steps.confirmed = Some(Confirmed { plan: want_plan() });
            let ended = host.confirm_within(&want_plan(), Duration::from_millis(50));
            (ended, host.out.len())
        },
    );
    assert!(matches!(ended, Err(Stop::Internal(_))), "{ended:?}");
    assert_eq!(out, 0);
    assert_eq!(sent, []);
}
