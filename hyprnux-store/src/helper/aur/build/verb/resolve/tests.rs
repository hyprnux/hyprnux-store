//! B9 on the stand-in `pacman` ([`Bench`]), its node's evaluated reading
//! pre-filled, and the AUR edges' rules on their own.

use std::collections::BTreeSet;

use super::super::shared::{Announced, Evaluated};
use super::super::snapshot::tests::{Bench, ID};
use super::*;
use crate::aurcheck::answer::Relation;
use crate::helper::aur::build::step::BuildId;
use crate::helper::aur::protocol::AurRefusalCode;

/// A reading of `pkgnames` that needs `needs`.
fn announced(pkgnames: &[&str], needs: &[&str]) -> Announced {
    Announced {
        base: "foo".parse().unwrap(),
        version: "1-1".parse().unwrap(),
        pkgnames: pkgnames.iter().map(|name| name.parse().unwrap()).collect(),
        sources: vec![],
        needs: needs
            .iter()
            .map(|need| Relation::parse(need).unwrap())
            .collect(),
        fetchers: vec![],
        builds_here: true,
        installs: vec![],
    }
}

const DOWNLOAD: &str = "resolving dependencies...\n\n\
    Packages (3) bar-1.0-1 libbaz-2.0-1 qux-3-1\n\nTotal Download Size:  0.01 MiB\n\n\
    :: Proceed with download? [Y/n] \n:: Retrieving packages...\n\
    checking keyring...\nchecking package integrity...\n";

/// B9 of node `foo` needing `needs`, with `basedb/` there as B4 leaves it:
/// its end, what it handed on, and every pacman argv.
fn resolve(bench: &Bench, needs: &[&str]) -> (Result<(), Stop>, Option<Resolved>, Vec<String>) {
    let (ended, resolved) = bench
        .run(b"", false, |host| {
            host.steps.evaluated.insert(
                0,
                Evaluated {
                    srcinfo: announced(&["foo", "foo-docs"], needs),
                },
            );
            bench.basedb();
            let cut = NetworkCut::never_made(BuildId::new(ID.parse().unwrap()).unwrap());
            let ended = host.resolve_step(&cut);
            (ended, host.steps.resolved.take())
        })
        .0;
    (ended, resolved, bench.runs())
}

fn dep(repo: &str, name: &str, version: &str) -> RepoDep {
    RepoDep {
        repo: repo.parse().unwrap(),
        name: name.parse().unwrap(),
        version: version.parse().unwrap(),
    }
}

fn names(names: &[&str]) -> Vec<PackageName> {
    names.iter().map(|name| name.parse().unwrap()).collect()
}

/// The plan runs on the needs (each once, the node's own packages left
/// out), every planned package is downloaded once into the run cache,
/// and the node's `prep` is the plan in pacman's order.
#[test]
fn the_repository_dependencies_are_planned_then_downloaded() {
    let bench = Bench::new("aur-b9-ok");
    bench.stage(
        "deps-plan",
        "extra/bar 1.0-1 100\ncore/libbaz 2.0-1 50\nextra/qux 3-1 7\n",
        "",
        0,
    );
    bench.stage("deps-download", DOWNLOAD, "", 0);
    let (ended, resolved, runs) = resolve(&bench, &["bar", "libbaz>=2", "bar", "foo-docs"]);
    assert_eq!(ended, Ok(()));
    assert_eq!(
        resolved,
        Some(Resolved {
            nodes: vec![ResolvedNode {
                repo_deps: vec![
                    dep("extra", "bar", "1.0-1"),
                    dep("core", "libbaz", "2.0-1"),
                    dep("extra", "qux", "3-1"),
                ],
                prep: names(&["bar", "libbaz", "qux"]),
            }],
            download_bytes: 157,
        })
    );
    let run = format!("/run/hyprnux-store/{ID}");
    assert_eq!(runs.len(), 2, "{runs:?}");
    assert!(
        runs[0].starts_with(&format!("--dbpath {run}/basedb"))
            && runs[0].contains(&format!(" --cachedir {run}/cache "))
            && runs[0].contains(" -Sp --needed ")
            && runs[0].ends_with(" -- bar libbaz "),
        "{runs:?}"
    );
    assert!(
        runs[1].starts_with(&format!("--dbpath {run}/basedb"))
            && runs[1].contains(" -Sw --needed --noconfirm --ask 64 ")
            && runs[1].ends_with(" -- bar libbaz qux "),
        "{runs:?}"
    );
}

/// A node with no repository dependency runs no pacman at all.
#[test]
fn no_repository_dependency_runs_nothing() {
    let bench = Bench::new("aur-b9-none");
    let (ended, resolved, runs) = resolve(&bench, &["foo-docs"]);
    assert_eq!(ended, Ok(()));
    assert_eq!(
        resolved,
        Some(Resolved {
            nodes: vec![ResolvedNode {
                repo_deps: vec![],
                prep: vec![],
            }],
            download_bytes: 0,
        })
    );
    assert_eq!(runs, Vec::<String>::new());
}

/// A name pacman cannot find is neither a repository's nor reviewed.
#[test]
fn a_name_pacman_cannot_find_refuses_unreviewed_dependency() {
    let bench = Bench::new("aur-b9-not-found");
    bench.stage("deps-plan", "", "error: target not found: bar\n", 1);
    let (ended, resolved, runs) = resolve(&bench, &["bar"]);
    assert_eq!(ended, Err(Stop::check(AurReason::UnreviewedDependency)));
    assert_eq!(resolved, None);
    assert_eq!(runs.len(), 1, "no download: {runs:?}");
}

/// A plan line from a repository `pacman-conf --repo-list` does not list
/// refuses before any download.
#[test]
fn a_repository_pacman_conf_does_not_list_refuses() {
    let bench = Bench::new("aur-b9-repo");
    bench.fake("repo-list", b"core\n");
    bench.stage(
        "deps-plan",
        "core/libbaz 2.0-1 50\nextra/bar 1.0-1 100\n",
        "",
        0,
    );
    let (ended, resolved, runs) = resolve(&bench, &["bar", "libbaz"]);
    assert_eq!(ended, Err(Stop::check(AurReason::UnreviewedDependency)));
    assert_eq!(resolved, None);
    assert_eq!(runs.len(), 1, "no download: {runs:?}");
}

/// More than 4 GiB to download refuses before the download starts.
#[test]
fn more_than_4_gib_refuses_before_the_download() {
    let bench = Bench::new("aur-b9-large");
    let half = DOWNLOAD_MAX / 2;
    bench.stage(
        "deps-plan",
        &format!("extra/bar 1.0-1 {half}\ncore/libbaz 2.0-1 {}\n", half + 1),
        "",
        0,
    );
    let (ended, resolved, runs) = resolve(&bench, &["bar", "libbaz"]);
    assert_eq!(ended, Err(Stop::check(AurReason::DiskSpace)));
    assert_eq!(resolved, None);
    assert_eq!(runs.len(), 1, "no download: {runs:?}");
}

/// Exactly 4 GiB passes.
#[test]
fn exactly_4_gib_passes() {
    let bench = Bench::new("aur-b9-at-cap");
    let half = DOWNLOAD_MAX / 2;
    bench.stage(
        "deps-plan",
        &format!("extra/bar 1.0-1 {half}\ncore/libbaz 2.0-1 {half}\n"),
        "",
        0,
    );
    bench.stage("deps-download", DOWNLOAD, "", 0);
    let (ended, resolved, _) = resolve(&bench, &["bar", "libbaz"]);
    assert_eq!(ended, Ok(()));
    assert_eq!(resolved.unwrap().download_bytes, DOWNLOAD_MAX);
}

/// A plan that is not `repo/name version size` lines, a version that is
/// not a package's, or a package twice refuses whole.
#[test]
fn an_unreadable_plan_refuses() {
    for plan in [
        "extra/bar 1.0-1\n",
        "extra/bar not-a-version! 1\n",
        "extra/bar 1.0-1 1\ncore/bar 1.0-1 1\n",
    ] {
        let bench = Bench::new("aur-b9-unreadable");
        bench.stage("deps-plan", plan, "", 0);
        let (ended, resolved, runs) = resolve(&bench, &["bar"]);
        let Err(Stop::Refused(refusal)) = ended else {
            panic!("{plan:?}: {ended:?}");
        };
        assert_eq!(refusal.code, AurRefusalCode::Question, "{plan:?}");
        assert_eq!(resolved, None, "{plan:?}");
        assert_eq!(runs.len(), 1, "{plan:?}: {runs:?}");
    }
}

/// A download pacman failed refuses, and nothing is handed on.
#[test]
fn a_failed_download_refuses() {
    let bench = Bench::new("aur-b9-download");
    bench.stage("deps-plan", "extra/bar 1.0-1 100\n", "", 0);
    bench.stage(
        "deps-download",
        "",
        "error: failed retrieving file 'bar-1.0-1-x86_64.pkg.tar.zst'\n",
        1,
    );
    let (ended, resolved, runs) = resolve(&bench, &["bar"]);
    assert!(matches!(&ended, Err(Stop::Refused(_))), "{ended:?}");
    assert_eq!(resolved, None);
    assert_eq!(runs.len(), 2);
}

/// B9 reads B8's readings: a node without one stops the build.
#[test]
fn no_resolve_before_the_evaluation() {
    let bench = Bench::new("aur-b9-unevaluated");
    let (ended, _) = bench
        .run(b"", false, |host| {
            let cut = NetworkCut::never_made(BuildId::new(ID.parse().unwrap()).unwrap());
            (host.resolve_step(&cut), host.steps.resolved.is_some())
        })
        .0;
    assert!(matches!(ended, Err(Stop::Internal(_))), "{ended:?}");
    assert_eq!(bench.runs(), Vec::<String>::new());
}

/// The splits of `readings`, which must pass.
fn splits(readings: &[Announced]) -> Vec<Split> {
    split(&readings.iter().collect::<Vec<_>>()).unwrap()
}

fn edges(edges: &[&[usize]]) -> Vec<BTreeSet<usize>> {
    edges
        .iter()
        .map(|to| to.iter().copied().collect())
        .collect()
}

/// A need another node's package names is an AUR edge, never sent to
/// pacman; the node's own packages are no need at all.
#[test]
fn a_need_another_node_builds_is_an_aur_edge() {
    let got = splits(&[
        announced(&["app"], &["libfoo", "glibc", "app", "libfoo-extra"]),
        announced(&["libfoo", "libfoo-extra"], &["zlib"]),
    ]);
    assert_eq!(
        got,
        [
            Split {
                aur: [1].into(),
                repo: names(&["glibc"]),
            },
            Split {
                aur: BTreeSet::new(),
                repo: names(&["zlib"]),
            },
        ]
    );
}

/// Depth 2 passes; depth 3 or a cycle refuses `too_deep`, whatever the
/// request claimed.
#[test]
fn the_evaluated_edges_are_held_to_depth_2_and_no_cycle() {
    let chain = |n: usize| -> Vec<Announced> {
        (0..n)
            .map(|at| {
                let me = format!("p{at}");
                let next = format!("p{}", at + 1);
                let needs: Vec<&str> = if at + 1 < n {
                    vec![next.as_str()]
                } else {
                    vec![]
                };
                announced(&[me.as_str()], &needs)
            })
            .collect()
    };
    let all = |n: usize| edges(&vec![&(0..n).collect::<Vec<_>>()[..]; n]);
    assert_eq!(check_edges(&splits(&chain(3)), &all(3)), Ok(()));
    assert_eq!(check_edges(&splits(&chain(4)), &all(4)), Err(too_deep()));
    let cycle = [announced(&["a"], &["b"]), announced(&["b"], &["a"])];
    assert_eq!(check_edges(&splits(&cycle), &all(2)), Err(too_deep()));
    // A cycle away from node 0 too.
    let cycle = [
        announced(&["a"], &[]),
        announced(&["b"], &["c"]),
        announced(&["c"], &["b"]),
    ];
    assert_eq!(check_edges(&splits(&cycle), &all(3)), Err(too_deep()));
}

/// An evaluated edge the request did not declare refuses
/// `unreviewed_dependency`; a declared one the evaluation dropped does not.
#[test]
fn an_undeclared_aur_edge_refuses() {
    let readings = [announced(&["app"], &["lib"]), announced(&["lib"], &[])];
    assert_eq!(
        check_edges(&splits(&readings), &edges(&[&[], &[]])),
        Err(unreviewed())
    );
    assert_eq!(
        check_edges(&splits(&readings), &edges(&[&[1], &[]])),
        Ok(())
    );
    let readings = [announced(&["app"], &[]), announced(&["lib"], &[])];
    assert_eq!(
        check_edges(&splits(&readings), &edges(&[&[1], &[]])),
        Ok(())
    );
}
