//! B8 on the bench: the offline plan `Evaluate(n)` gets, the reading it
//! hands on, and the refusals on what the evaluated recipe says.

use super::super::testing::*;
use super::*;
use crate::helper::aur::build::checks::fake::FakeChecks;
use crate::helper::aur::build::runner::fake::{FakeContainers, Scripted};
use crate::helper::aur::build::step::Step;
use crate::helper::aur::net::netlink::NetnsCookie;
use crate::helper::aur::net::resolv::ResolvConf;
use crate::helper::aur::net::token::FetchNetns;
use crate::ident::{GitRef, SourceSum};
use crate::url::PublicUrl;

fn n0() -> NodeIndex {
    NodeIndex::new(0).unwrap()
}

fn url(text: &str) -> PublicUrl {
    PublicUrl::try_from(text.to_string()).unwrap()
}

fn file(index: usize, name: &str, sum: u8) -> AnnouncedSource {
    AnnouncedSource {
        index,
        kind: AnnouncedKind::File {
            name: name.parse().unwrap(),
            url: url(&format!("https://example.org/{name}")),
            sum: Some(SourceSum::Sha256([sum; 32])),
        },
    }
}

fn git(index: usize, tag: &str) -> AnnouncedSource {
    AnnouncedSource {
        index,
        kind: AnnouncedKind::Git {
            name: "foo".parse().unwrap(),
            url: url("https://example.org/foo.git"),
            fragment: GitRef::Tag(tag.parse().unwrap()),
        },
    }
}

/// A local patch (0), a download (1) and a git source (2).
fn announced() -> Announced {
    Announced {
        base: "foo".parse().unwrap(),
        version: "1-1".parse().unwrap(),
        pkgnames: vec!["foo".parse().unwrap()],
        sources: vec![
            AnnouncedSource {
                index: 0,
                kind: AnnouncedKind::Local {
                    name: "foo.patch".parse().unwrap(),
                },
            },
            file(1, "foo-1.tar.gz", 7),
            git(2, "v1"),
        ],
        needs: vec![],
        fetchers: vec![],
        builds_here: true,
        installs: vec![],
    }
}

fn evaluates() -> Scripted {
    Scripted::ends(
        Step::Evaluate(n0()),
        Ok(Some(Collected::Evaluate(b"pkgbase = foo\n".to_vec()))),
    )
}

fn reads(srcinfo: Announced) -> FakeChecks {
    FakeChecks {
        srcinfo: [Ok(srcinfo)].into(),
        ..FakeChecks::default()
    }
}

/// Runs B8 on node 0 (`ignore_arch` as given) after a cut of the fetch
/// namespace whose cookie was 7; returns its end and what it handed on.
fn evaluate(
    label: &str,
    ignore_arch: bool,
    containers: FakeContainers,
    checks: FakeChecks,
) -> (Result<(), Stop>, Option<Evaluated>) {
    let mut built = node();
    built.ignore_arch = ignore_arch;
    let (got, _) = with_host(label, &[built], b"", containers, checks, |host| {
        let cut = NetworkCut::after_cut(FetchNetns::checked(
            host.id.clone(),
            NetnsCookie::of(7),
            ResolvConf::of(&host.id),
        ));
        let ended = host.evaluate_step(&cut, n0(), &announced());
        (ended, host.steps.evaluated.get(&0).cloned())
    });
    got
}

fn refusal(ended: Result<(), Stop>) -> AurRefusal {
    match ended {
        Err(Stop::Refused(refusal)) => *refusal,
        other => panic!("{other:?}"),
    }
}

#[test]
fn an_evaluation_runs_offline_on_the_reviewed_recipe_and_hands_on_its_reading() {
    for fetched in [true, false] {
        let containers = FakeContainers::new([evaluates()]);
        let log = containers.log();
        let ((ended, argv, evaluated), _) = with_host(
            "aur-evaluate-runs",
            &[node()],
            b"",
            containers,
            reads(announced()),
            |host| {
                let cut = if fetched {
                    NetworkCut::after_cut(FetchNetns::checked(
                        host.id.clone(),
                        NetnsCookie::of(7),
                        ResolvConf::of(&host.id),
                    ))
                } else {
                    NetworkCut::never_made(host.id.clone())
                };
                let ended = host.evaluate_step(&cut, n0(), &announced());
                let argv = container::evaluate(&cut, n0(), host.limits).to_vec();
                (ended, argv, host.steps.evaluated.get(&0).cloned())
            },
        );
        assert_eq!(ended, Ok(()));
        let ran = log.borrow();
        assert_eq!(ran.len(), 1);
        assert_eq!(ran[0].argv, argv);
        let recipe = node()
            .files
            .into_iter()
            .map(|file| PlanFile {
                name: file.name,
                sha256: file.sha256,
            })
            .collect();
        assert_eq!(
            ran[0].plan,
            StagePlan::Evaluate(EvaluatePlan {
                recipe,
                network: NetRule {
                    fetch_cookie: fetched.then_some(NetnsCookie::of(7)),
                    optin_cookie: None,
                },
            })
        );
        assert_eq!(
            evaluated,
            Some(Evaluated {
                srcinfo: announced()
            })
        );
    }
}

#[test]
fn evaluated_sources_that_are_not_the_announced_ones_refuse() {
    let mut other = announced();
    other.sources[1] = file(1, "foo-1.tar.gz", 8);
    let (ended, evaluated) = evaluate(
        "aur-evaluate-mismatch",
        false,
        FakeContainers::new([evaluates()]),
        reads(other),
    );
    let refusal = refusal(ended);
    assert_eq!(refusal.code, AurRefusalCode::BuildCheck);
    assert_eq!(refusal.detail.reason, Some(AurReason::SourcesMismatch));
    assert_eq!(refusal.detail.node, Some(0));
    assert_eq!(refusal.detail.source, Some(1));
    assert_eq!(refusal.detail.field, Some(SourceField::Sum));
    assert_eq!(evaluated, None);
}

/// The first difference, and what differs there.
#[test]
fn a_mismatch_names_its_first_difference() {
    let with = |edit: &dyn Fn(&mut Vec<AnnouncedSource>)| {
        let mut other = announced();
        edit(&mut other.sources);
        mismatch(&announced(), &other)
    };
    assert_eq!(with(&|_| {}), None);
    assert_eq!(
        with(&|s| s[1] = file(1, "foo-2.tar.gz", 7)),
        Some((1, SourceField::Name))
    );
    assert_eq!(
        with(&|s| {
            s[1].kind = match s[1].kind.clone() {
                AnnouncedKind::File { name, sum, .. } => AnnouncedKind::File {
                    name,
                    url: url("https://example.net/foo-1.tar.gz"),
                    sum,
                },
                other => other,
            }
        }),
        Some((1, SourceField::Url))
    );
    assert_eq!(
        with(&|s| s[1] = file(1, "foo-1.tar.gz", 8)),
        Some((1, SourceField::Sum))
    );
    assert_eq!(
        with(&|s| s[2] = git(2, "v2")),
        Some((2, SourceField::Fragment))
    );
    assert_eq!(
        with(&|s| s[0].kind = AnnouncedKind::Local {
            name: "bar.patch".parse().unwrap()
        }),
        Some((0, SourceField::Name))
    );
    // Same sources, another order: the first moved one.
    assert_eq!(
        with(&|s| {
            let moved = s[1].kind.clone();
            s[1].kind = s[2].kind.clone();
            s[2].kind = moved;
        }),
        Some((1, SourceField::Order))
    );
    // A source more, a source less, or of another kind.
    assert_eq!(
        with(&|s| s.push(file(3, "data.bin", 9))),
        Some((3, SourceField::Entry))
    );
    assert_eq!(with(&|s| drop(s.pop())), Some((2, SourceField::Entry)));
    assert_eq!(
        with(&|s| s[1].kind = git(1, "v1").kind),
        Some((1, SourceField::Order))
    );
    assert_eq!(
        with(&|s| s[2].kind = file(2, "foo", 7).kind),
        Some((2, SourceField::Entry))
    );
}

#[test]
fn an_evaluated_recipe_of_another_base_refuses() {
    let mut other = announced();
    other.base = "bar".parse().unwrap();
    let (ended, evaluated) = evaluate(
        "aur-evaluate-base",
        false,
        FakeContainers::new([evaluates()]),
        reads(other),
    );
    let refusal = refusal(ended);
    assert_eq!(refusal.code, AurRefusalCode::BuildCheck);
    assert_eq!(refusal.detail.reason, Some(AurReason::BaseMismatch));
    assert_eq!(refusal.detail.node, Some(0));
    assert_eq!(evaluated, None);
}

#[test]
fn a_recipe_that_does_not_build_here_refuses_unless_the_person_chose_to_try() {
    let mut elsewhere = announced();
    elsewhere.builds_here = false;
    let (ended, evaluated) = evaluate(
        "aur-evaluate-arch",
        false,
        FakeContainers::new([evaluates()]),
        reads(elsewhere.clone()),
    );
    let refusal = refusal(ended);
    assert_eq!(refusal.code, AurRefusalCode::BuildCheck);
    assert_eq!(refusal.detail.reason, Some(AurReason::Architecture));
    assert_eq!(refusal.detail.node, Some(0));
    assert_eq!(evaluated, None);

    let (ended, evaluated) = evaluate(
        "aur-evaluate-arch-tried",
        true,
        FakeContainers::new([evaluates()]),
        reads(elsewhere.clone()),
    );
    assert_eq!(ended, Ok(()));
    assert_eq!(evaluated, Some(Evaluated { srcinfo: elsewhere }));
}

#[test]
fn ignore_arch_on_a_recipe_that_builds_here_is_a_bad_request() {
    let (ended, evaluated) = evaluate(
        "aur-evaluate-ignore-arch",
        true,
        FakeContainers::new([evaluates()]),
        reads(announced()),
    );
    let refusal = refusal(ended);
    assert_eq!(refusal.code, AurRefusalCode::Request);
    assert_eq!(refusal.detail.node, Some(0));
    assert_eq!(evaluated, None);
}

#[test]
fn a_failed_or_unreadable_evaluation_hands_nothing_on() {
    let failed = Stop::refused(AurRefusalCode::BuildFailed, Some(AurReason::StepFailed));
    let (ended, evaluated) = evaluate(
        "aur-evaluate-fails",
        false,
        FakeContainers::new([Scripted::ends(Step::Evaluate(n0()), Err(failed.clone()))]),
        reads(announced()),
    );
    assert_eq!(ended, Err(failed));
    assert_eq!(evaluated, None);

    let checker = Stop::check(AurReason::Checker);
    let (ended, evaluated) = evaluate(
        "aur-evaluate-checker",
        false,
        FakeContainers::new([evaluates()]),
        FakeChecks {
            srcinfo: [Err(checker.clone())].into(),
            ..FakeChecks::default()
        },
    );
    assert_eq!(ended, Err(checker));
    assert_eq!(evaluated, None);

    let (ended, evaluated) = evaluate(
        "aur-evaluate-nothing",
        false,
        FakeContainers::new([Scripted::ends(Step::Evaluate(n0()), Ok(None))]),
        reads(announced()),
    );
    assert!(matches!(ended, Err(Stop::Internal(_))), "{ended:?}");
    assert_eq!(evaluated, None);
}

#[test]
fn a_node_is_evaluated_once() {
    let containers = FakeContainers::default();
    let log = containers.log();
    let (ended, _) = with_host(
        "aur-evaluate-once",
        &[node()],
        b"",
        containers,
        FakeChecks::default(),
        |host| {
            host.steps.evaluated.insert(
                0,
                Evaluated {
                    srcinfo: announced(),
                },
            );
            let cut = NetworkCut::never_made(host.id.clone());
            host.evaluate_step(&cut, n0(), &announced())
        },
    );
    assert!(matches!(ended, Err(Stop::Internal(_))), "{ended:?}");
    assert!(log.borrow().is_empty());
}

/// What makepkg would pack as the install script must be the file the
/// reviewed `.SRCINFO` named: another one is `install_script_unreviewed`.
#[test]
fn an_install_script_other_than_the_reviewed_one_refuses() {
    let mut other = announced();
    other.installs = vec![crate::aurcheck::answer::PackageInstall {
        pkgname: "foo".parse().unwrap(),
        file: "foo.patch".parse().unwrap(),
    }];
    let (ended, evaluated) = evaluate(
        "aur-evaluate-install",
        false,
        FakeContainers::new([evaluates()]),
        reads(other),
    );
    let refusal = refusal(ended);
    assert_eq!(refusal.code, AurRefusalCode::BuildCheck);
    assert_eq!(
        refusal.detail.reason,
        Some(AurReason::InstallScriptUnreviewed)
    );
    assert_eq!(refusal.detail.node, Some(0));
    assert_eq!(evaluated, None);
}
