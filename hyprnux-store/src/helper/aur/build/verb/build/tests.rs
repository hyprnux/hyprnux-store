//! B11 and `build.json` on the bench: scripted containers and checks, the
//! shipped protected list, the output folder read back as `install_aur`
//! reads it.

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::PathBuf;

use sha2::{Digest, Sha256};

use super::super::shared::{AnnouncedSource, Evaluated, FetchedNode, Resolved, ResolvedNode};
use super::super::testing::{node, with_host, CALLER};
use super::*;
use crate::aurcheck::answer::{Capped, PackageAnswer, Relation, RELATIONS_MAX};
use crate::helper::aur::build::checks::fake::FakeChecks;
use crate::helper::aur::build::export::Exported;
use crate::helper::aur::build::paths;
use crate::helper::aur::build::runner::fake::{FakeContainers, RanLog, Scripted};
use crate::helper::aur::build::step::Step;
use crate::helper::aur::net::netlink::NetnsCookie;
use crate::helper::aur::net::resolv::ResolvConf;
use crate::helper::aur::protocol::{
    AurDetail, AurHelperMessage, AurRefusal, BuildStep, PackageSummary, EXPORT_FILES_MAX, MAX_NODES,
};
use crate::helper::protocol::Route;
use crate::ident::{GitObjectId, GitRef, PackageName, Sha256Hex};
use crate::url::PublicUrl;

const FILE: &str = "foo-1.0-1-x86_64.pkg.tar.zst";
const DEBUG: &str = "foo-debug-1.0-1-x86_64.pkg.tar.zst";
const PACKAGE: &[u8] = b"the package";

type Host<'h> = RealHost<'h, std::os::unix::net::UnixStream, Vec<u8>>;

fn sha(bytes: &[u8]) -> Sha256Hex {
    Sha256Hex::from_bytes(Sha256::digest(bytes).into())
}

fn at(n: usize) -> NodeIndex {
    NodeIndex::new(n).unwrap()
}

fn name(text: &str) -> PackageName {
    text.parse().unwrap()
}

fn relations(items: &[&str]) -> Capped<Relation, RELATIONS_MAX> {
    Capped::new(
        items
            .iter()
            .map(|item| Relation::parse(item).unwrap())
            .collect(),
    )
    .unwrap()
}

fn answer(pkgname: &str) -> PackageAnswer {
    PackageAnswer {
        pkgname: name(pkgname),
        pkgbase: "foo".parse().unwrap(),
        pkgver: "1.0-1".parse().unwrap(),
        arch: "x86_64".parse().unwrap(),
        depends: relations(&["glibc"]),
        provides: relations(&[]),
        conflicts: relations(&[]),
        replaces: relations(&[]),
        install_script: None,
        setid_entries: 1,
        outside_usr: 2,
        systemd_units: 3,
        pacman_hooks: 4,
        entries: 10,
    }
}

fn summary() -> PackageSummary {
    PackageSummary {
        install_script: None,
        setid_entries: 1,
        outside_usr: 2,
        systemd_units: 3,
        pacman_hooks: 4,
        entries: 10,
    }
}

/// What B8 read for `foo`: version 1.0-1, the one name `foo`, no source.
fn evaluated() -> Announced {
    Announced {
        base: "foo".parse().unwrap(),
        version: "1.0-1".parse().unwrap(),
        pkgnames: vec![name("foo")],
        sources: vec![],
        needs: vec![],
        fetchers: vec![],
        builds_here: true,
        installs: vec![],
    }
}

fn exported(file: &str, bytes: &[u8]) -> Exported {
    Exported {
        file: file.parse().unwrap(),
        sha256: sha(bytes),
        size: bytes.len() as u64,
    }
}

/// `Build(n)` writes `files` into the output folder and exports them.
fn builds(n: usize, files: &[(&str, &[u8])]) -> Scripted {
    Scripted {
        step: Step::Build(at(n)),
        lines: vec![],
        files: files
            .iter()
            .map(|(file, bytes)| ((*file).to_owned(), bytes.to_vec()))
            .collect(),
        ended: Ok(Some(Collected::Build(
            files
                .iter()
                .map(|(file, bytes)| exported(file, bytes))
                .collect(),
        ))),
    }
}

fn checks(answers: &[(&str, PackageAnswer)]) -> FakeChecks {
    FakeChecks {
        packages: answers
            .iter()
            .map(|(file, answer)| ((*file).to_owned(), Ok(answer.clone())))
            .collect::<BTreeMap<_, _>>(),
        ..FakeChecks::default()
    }
}

/// The shipped protected list at its place in the sandbox, 0644.
fn protected_list(host: &Host<'_>) {
    let dir = host.root.base().join("usr/lib/hyprnux-store");
    fs::create_dir_all(&dir).unwrap();
    for folder in ["usr", "usr/lib", "usr/lib/hyprnux-store"] {
        fs::set_permissions(
            host.root.base().join(folder),
            fs::Permissions::from_mode(0o755),
        )
        .unwrap();
    }
    let file = dir.join("protected-packages.json");
    fs::write(
        &file,
        include_bytes!("../../../../../../data/helper/protected-packages.json"),
    )
    .unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
}

/// B5 to B9 done for every node: announced and evaluated as `foo`, no
/// repository dependency.
fn ready(host: &mut Host<'_>, list: bool) {
    if list {
        protected_list(host);
    }
    for at in 0..host.nodes.len() {
        host.steps.announced.insert(at, evaluated());
        host.steps.evaluated.insert(
            at,
            Evaluated {
                srcinfo: evaluated(),
            },
        );
    }
    host.steps.resolved = Some(Resolved {
        nodes: host
            .nodes
            .iter()
            .map(|_| ResolvedNode {
                repo_deps: vec![],
                prep: vec![],
            })
            .collect(),
        download_bytes: 0,
    });
}

fn cut(host: &Host<'_>) -> NetworkCut {
    NetworkCut::never_made(host.id.clone())
}

fn output(host: &Host<'_>) -> PathBuf {
    host.root
        .base()
        .join(paths::built(&host.id).trim_start_matches('/'))
}

fn listing(host: &Host<'_>) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(output(host))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

/// One build of `nodes`, with `script` and `answers`: what `test`
/// returned and the runs asked.
fn bench<T>(
    nodes: &[BuildNode],
    script: Vec<Scripted>,
    answers: &[(&str, PackageAnswer)],
    test: impl FnOnce(&mut Host<'_>) -> T,
) -> (T, RanLog) {
    let containers = FakeContainers::new(script);
    let log = containers.log();
    let (got, _) = with_host(
        "aur-verb-build",
        nodes,
        b"",
        containers,
        checks(answers),
        test,
    );
    (got, log)
}

fn refusal(ended: Result<(), Stop>) -> (AurRefusalCode, Option<AurReason>) {
    match ended {
        Err(Stop::Refused(refusal)) => (refusal.code, refusal.detail.reason),
        other => panic!("{other:?}"),
    }
}

fn internal_stop(ended: Result<(), Stop>) {
    assert!(matches!(ended, Err(Stop::Internal(_))), "{ended:?}");
}

#[test]
fn prep_runs_the_signed_prep_with_the_resolved_packages_even_none() {
    for prep in [vec![], vec![name("glibc"), name("zlib")]] {
        let script = vec![Scripted::ends(Step::Prep(at(0)), Ok(None))];
        let (ended, log) = bench(&[node()], script, &[], |host| {
            ready(host, false);
            host.steps.resolved.as_mut().unwrap().nodes[0].prep = prep.clone();
            host.prep_step(&cut(host), at(0))
        });
        assert_eq!(ended, Ok(()));
        let ran = log.borrow();
        assert_eq!(ran.len(), 1);
        assert_eq!(ran[0].step, Step::Prep(at(0)));
        assert_eq!(
            ran[0].plan,
            StagePlan::Prep(PrepPlan {
                packages: prep.clone()
            })
        );
        // Signed: no user namespace.
        assert!(!ran[0].argv.iter().any(|arg| arg == "--private-users=pick"));
    }
}

#[test]
fn prep_before_b9_or_with_an_export_stops() {
    let (ended, log) = bench(&[node()], vec![], &[], |host| {
        host.prep_step(&cut(host), at(0))
    });
    internal_stop(ended);
    assert!(log.borrow().is_empty());

    let script = vec![Scripted::ends(
        Step::Prep(at(0)),
        Ok(Some(Collected::Build(vec![]))),
    )];
    let (ended, _) = bench(&[node()], script, &[], |host| {
        ready(host, false);
        host.prep_step(&cut(host), at(0))
    });
    internal_stop(ended);
}

#[test]
fn a_build_checks_its_package_and_writes_a_record_install_aur_accepts() {
    let script = vec![builds(0, &[(FILE, PACKAGE)])];
    let answers = [(FILE, answer("foo"))];
    let (got, log) = bench(&[node()], script, &answers, |host| {
        ready(host, true);
        let built = host.build_step(&cut(host), at(0), None);
        let recorded = host.record_step();
        let record = fs::read(output(host).join(RECORD_FILE)).unwrap();
        let meta = fs::metadata(output(host).join(RECORD_FILE)).unwrap();
        let again = host.record_step();
        (
            built,
            recorded,
            record,
            meta.mode() & 0o7777,
            again,
            host.steps.built.clone(),
            listing(host),
        )
    });
    let (built, recorded, record, mode, again, steps, files) = got;
    assert_eq!(built, Ok(()));
    assert_eq!(recorded, Ok(()));
    assert_eq!(mode, 0o644);
    internal_stop(again);
    assert_eq!(files, [RECORD_FILE, FILE]);
    assert_eq!(
        steps,
        [BuiltNode {
            node: at(0),
            packages: vec![BuiltPackage {
                node: at(0),
                name: name("foo"),
                version: "1.0-1".parse().unwrap(),
                file: FILE.parse().unwrap(),
                sha256: sha(PACKAGE),
                size: PACKAGE.len() as u64,
                summary: summary(),
            }],
        }]
    );

    let record = BuildRecord::parse(&record).unwrap();
    assert_eq!(record.uid, CALLER);
    let nodes = record.nodes.as_slice();
    assert_eq!(nodes.len(), 1);
    assert_eq!(nodes[0].base, node().base);
    assert_eq!(nodes[0].pkgnames.as_slice(), [name("foo")]);
    assert!(!nodes[0].network);
    assert_eq!(nodes[0].recipe.as_slice().len(), node().files.len());
    assert_eq!(
        nodes[0].packages.as_slice(),
        [RecordPackage {
            file: FILE.parse().unwrap(),
            name: name("foo"),
            sha256: sha(PACKAGE),
            size: PACKAGE.len() as u64,
            install: None,
        }]
    );

    let ran = log.borrow();
    assert_eq!(ran.len(), 1);
    assert_eq!(ran[0].step, Step::Build(at(0)));
    let StagePlan::Build(plan) = &ran[0].plan else {
        panic!("{:?}", ran[0].plan);
    };
    assert_eq!(
        plan.recipe,
        node()
            .files
            .iter()
            .map(|file| PlanFile {
                name: file.name.clone(),
                sha256: file.sha256,
            })
            .collect::<Vec<_>>()
    );
    assert_eq!(
        plan.network,
        NetRule {
            fetch_cookie: None,
            optin_cookie: None
        }
    );
    assert_eq!(plan.sources, []);
    assert_eq!(plan.aur_deps, Vec::<PackageFileName>::new());
    assert_eq!(plan.jobs, super::super::testing::limits().jobs());
    assert!(!plan.ignore_arch);
    assert!(ran[0].argv.iter().any(|arg| arg == "--private-users=pick"));
    assert!(ran[0].argv.iter().any(|arg| arg == "--private-network"));
}

#[test]
fn a_build_asked_to_ignore_the_architecture_says_so_to_the_stage() {
    let mut ticked = node();
    ticked.ignore_arch = true;
    let script = vec![builds(0, &[(FILE, PACKAGE)])];
    let (ended, log) = bench(&[ticked], script, &[(FILE, answer("foo"))], |host| {
        ready(host, true);
        host.build_step(&cut(host), at(0), None)
    });
    assert_eq!(ended, Ok(()));
    let StagePlan::Build(plan) = &log.borrow()[0].plan else {
        panic!()
    };
    assert!(plan.ignore_arch);
}

#[test]
fn a_ticked_build_runs_in_its_own_namespace_and_an_unmatched_tick_stops() {
    let mut ticked = node();
    ticked.network = true;
    let script = vec![builds(0, &[(FILE, PACKAGE)])];
    let (ended, log) = bench(
        &[ticked.clone()],
        script,
        &[(FILE, answer("foo"))],
        |host| {
            ready(host, true);
            let optin = OptinNetns::checked(
                host.id.clone(),
                at(0),
                NetnsCookie::of(7),
                ResolvConf::of(&host.id),
            );
            host.build_step(&cut(host), at(0), Some(&optin))
        },
    );
    assert_eq!(ended, Ok(()));
    let ran = log.borrow();
    let StagePlan::Build(plan) = &ran[0].plan else {
        panic!()
    };
    assert_eq!(plan.network.optin_cookie, Some(NetnsCookie::of(7)));
    assert!(!ran[0].argv.iter().any(|arg| arg == "--private-network"));

    // Ticked with no namespace, or a namespace for an unticked node: no run.
    for (request, optin) in [(ticked, false), (node(), true)] {
        let (ended, log) = bench(&[request], vec![], &[], |host| {
            ready(host, true);
            let optin = optin.then(|| {
                OptinNetns::checked(
                    host.id.clone(),
                    at(0),
                    NetnsCookie::of(7),
                    ResolvConf::of(&host.id),
                )
            });
            host.build_step(&cut(host), at(0), optin.as_ref())
        });
        internal_stop(ended);
        assert!(log.borrow().is_empty());
    }
}

#[test]
fn a_debug_package_the_recipe_asked_for_is_left_out_of_the_output() {
    let script = vec![builds(0, &[(FILE, PACKAGE), (DEBUG, b"debug")])];
    let answers = [(FILE, answer("foo")), (DEBUG, answer("foo-debug"))];
    let (got, _) = bench(&[node()], script, &answers, |host| {
        ready(host, true);
        let ended = host.build_step(&cut(host), at(0), None);
        (ended, host.steps.built.clone(), listing(host))
    });
    let (ended, built, files) = got;
    assert_eq!(ended, Ok(()));
    assert_eq!(built.len(), 1);
    assert_eq!(built[0].packages.len(), 1);
    assert_eq!(built[0].packages[0].name, name("foo"));
    assert_eq!(files, [FILE]);
}

#[test]
fn a_debug_name_the_recipe_builds_is_the_checkers_to_refuse() {
    // `foo-debug` among the evaluated names is not dropped: the checker
    // refuses it.
    let script = vec![builds(0, &[(DEBUG, b"debug")])];
    let (ended, _) = bench(&[node()], script, &[(DEBUG, answer("foo-debug"))], |host| {
        ready(host, true);
        let names = vec![name("foo"), name("foo-debug")];
        host.steps.evaluated.get_mut(&0).unwrap().srcinfo.pkgnames = names;
        host.build_step(&cut(host), at(0), None)
    });
    assert_eq!(
        refusal(ended),
        (AurRefusalCode::BuildCheck, Some(AurReason::Checker))
    );
}

#[test]
fn a_package_that_would_stand_for_a_protected_one_refuses() {
    // Each `.PKGINFO` route of the protected list, by its field.
    type Set = fn(&mut PackageAnswer, Capped<Relation, RELATIONS_MAX>);
    let routes: [(&str, Set, Route); 3] = [
        ("glibc", |a, r| a.provides = r, Route::OtherRepository),
        ("pacman", |a, r| a.conflicts = r, Route::Conflict),
        ("sudo", |a, r| a.replaces = r, Route::Replacement),
    ];
    for (protected, set, route) in routes {
        let mut answered = answer("foo");
        set(&mut answered, relations(&[protected]));
        let script = vec![builds(0, &[(FILE, PACKAGE)])];
        let (ended, _) = bench(&[node()], script, &[(FILE, answered)], |host| {
            ready(host, true);
            let ended = host.build_step(&cut(host), at(0), None);
            assert!(host.steps.built.is_empty(), "{protected}");
            ended
        });
        let Err(Stop::Refused(refusal)) = ended else {
            panic!("{protected}: {ended:?}");
        };
        assert_eq!(refusal.code, AurRefusalCode::Protected, "{protected}");
        assert_eq!(refusal.detail.name, Some(name(protected)), "{protected}");
        assert_eq!(refusal.detail.route, Some(route), "{protected}");
    }
}

#[test]
fn an_unreadable_protected_list_refuses_the_build() {
    let script = vec![builds(0, &[(FILE, PACKAGE)])];
    let (ended, _) = bench(&[node()], script, &[(FILE, answer("foo"))], |host| {
        ready(host, false);
        host.build_step(&cut(host), at(0), None)
    });
    let (code, reason) = refusal(ended);
    assert_eq!(code, AurRefusalCode::UnsafeInstall);
    assert_eq!(reason, Some(AurReason::ProtectedList));
}

#[test]
fn no_package_or_one_name_twice_refuses() {
    let (ended, _) = bench(&[node()], vec![builds(0, &[])], &[], |host| {
        ready(host, true);
        host.build_step(&cut(host), at(0), None)
    });
    assert_eq!(
        refusal(ended),
        (AurRefusalCode::BuildFailed, Some(AurReason::Export))
    );

    let other = "foo-1.0-1-any.pkg.tar.zst";
    let script = vec![builds(0, &[(FILE, PACKAGE), (other, b"again")])];
    let answers = [(FILE, answer("foo")), (other, answer("foo"))];
    let (ended, _) = bench(&[node()], script, &answers, |host| {
        ready(host, true);
        host.build_step(&cut(host), at(0), None)
    });
    assert_eq!(
        refusal(ended),
        (AurRefusalCode::BuildCheck, Some(AurReason::Checker))
    );
}

#[test]
fn a_build_before_its_evaluation_or_announce_runs_nothing() {
    for drop_evaluated in [true, false] {
        let (ended, log) = bench(&[node()], vec![], &[], |host| {
            ready(host, true);
            if drop_evaluated {
                host.steps.evaluated.clear();
            } else {
                host.steps.announced.clear();
            }
            host.build_step(&cut(host), at(0), None)
        });
        internal_stop(ended);
        assert!(log.borrow().is_empty());
    }
}

/// Node 0 needs 1, which needs 2: `[0 -> 1 -> 2]`.
fn chain() -> Vec<BuildNode> {
    let mut nodes = vec![node(), node(), node()];
    nodes[0].aur_deps = vec![at(1)];
    nodes[1].aur_deps = vec![at(2)];
    nodes
}

fn built_node(n: usize, files: &[&str]) -> BuiltNode {
    BuiltNode {
        node: at(n),
        packages: files
            .iter()
            .map(|file| BuiltPackage {
                node: at(n),
                name: name("foo"),
                version: "1.0-1".parse().unwrap(),
                file: file.parse().unwrap(),
                sha256: sha(file.as_bytes()),
                size: 100,
                summary: summary(),
            })
            .collect(),
    }
}

#[test]
fn a_build_gets_the_packages_of_every_aur_dependency_below_it() {
    let files = |list: &[&str]| -> Vec<PackageFileName> {
        list.iter().map(|file| file.parse().unwrap()).collect()
    };
    let (got, _) = bench(&chain(), vec![], &[], |host| {
        host.steps
            .built
            .push(built_node(2, &["c-1-1-x86_64.pkg.tar.zst"]));
        host.steps.built.push(built_node(
            1,
            &["b-1-1-x86_64.pkg.tar.zst", "b2-1-1-x86_64.pkg.tar.zst"],
        ));
        (
            host.aur_dep_files(at(0)),
            host.aur_dep_files(at(1)),
            host.aur_dep_files(at(2)),
            host.output_bytes(),
        )
    });
    let (zero, one, two, bytes) = got;
    assert_eq!(
        zero,
        Ok(files(&[
            "b-1-1-x86_64.pkg.tar.zst",
            "b2-1-1-x86_64.pkg.tar.zst",
            "c-1-1-x86_64.pkg.tar.zst"
        ]))
    );
    assert_eq!(one, Ok(files(&["c-1-1-x86_64.pkg.tar.zst"])));
    assert_eq!(two, Ok(vec![]));
    assert_eq!(bytes, 300);
}

#[test]
fn a_dependency_not_built_stops() {
    let (missing, _) = bench(&chain(), vec![], &[], |host| {
        host.steps
            .built
            .push(built_node(2, &["c-1-1-x86_64.pkg.tar.zst"]));
        host.aur_dep_files(at(0))
    });
    assert!(matches!(missing, Err(Stop::Internal(_))), "{missing:?}");
}

#[test]
fn the_aur_dependency_cap_is_every_other_node_with_its_most_exports() {
    assert_eq!(AUR_DEPS_MAX, (MAX_NODES - 1) * EXPORT_FILES_MAX);
}

/// Node 0 needs every other node of the largest request, each built with
/// its most exports: the cap exactly, then one package more refuses.
#[test]
fn the_largest_request_fits_the_aur_dependency_cap_and_one_more_refuses() {
    let mut nodes = vec![node(); MAX_NODES];
    nodes[0].aur_deps = (1..MAX_NODES).map(at).collect();
    let names = |n: usize, count: usize| -> Vec<String> {
        (0..count)
            .map(|file| format!("p{n}x{file}-1-1-x86_64.pkg.tar.zst"))
            .collect()
    };
    let (got, _) = bench(&nodes, vec![], &[], |host| {
        for n in 1..MAX_NODES {
            let files = names(n, EXPORT_FILES_MAX);
            let files: Vec<&str> = files.iter().map(String::as_str).collect();
            host.steps.built.push(built_node(n, &files));
        }
        let full = host.aur_dep_files(at(0)).map(|files| files.len());
        let files = names(1, EXPORT_FILES_MAX + 1);
        let files: Vec<&str> = files.iter().map(String::as_str).collect();
        host.steps.built[0] = built_node(1, &files);
        let over = host.aur_dep_files(at(0)).map(|files| files.len());
        (full, over)
    });
    let (full, over) = got;
    assert_eq!(full, Ok(AUR_DEPS_MAX));
    assert_eq!(
        refusal(over.map(drop)),
        (AurRefusalCode::BuildFailed, Some(AurReason::Export))
    );
}

#[test]
fn a_build_with_aur_dependencies_binds_them_and_names_their_files() {
    let mut nodes = vec![node(), node()];
    nodes[0].aur_deps = vec![at(1)];
    let script = vec![builds(0, &[(FILE, PACKAGE)])];
    let (ended, log) = bench(&nodes, script, &[(FILE, answer("foo"))], |host| {
        ready(host, true);
        host.steps
            .built
            .push(built_node(1, &["b-1-1-x86_64.pkg.tar.zst"]));
        host.build_step(&cut(host), at(0), None)
    });
    assert_eq!(ended, Ok(()));
    let ran = log.borrow();
    let StagePlan::Build(plan) = &ran[0].plan else {
        panic!()
    };
    assert_eq!(
        plan.aur_deps,
        ["b-1-1-x86_64.pkg.tar.zst"
            .parse::<PackageFileName>()
            .unwrap()]
    );
}

#[test]
fn the_record_waits_for_every_node() {
    let script = vec![builds(0, &[(FILE, PACKAGE)])];
    let nodes = [node(), node()];
    let (got, _) = bench(&nodes, script, &[(FILE, answer("foo"))], |host| {
        ready(host, true);
        let built = host.build_step(&cut(host), at(0), None);
        let unbuilt = host.record_step();
        host.steps.evaluated.remove(&1);
        let unevaluated = host.record_step();
        (built, unbuilt, unevaluated, listing(host))
    });
    let (built, unbuilt, unevaluated, files) = got;
    assert_eq!(built, Ok(()));
    internal_stop(unbuilt);
    internal_stop(unevaluated);
    assert_eq!(files, [FILE]);
}

#[test]
fn src_is_made_once_as_b6_makes_it_and_held_to_its_mode() {
    let (got, _) = bench(&[node()], vec![], &[], |host| {
        let work = host
            .root
            .base()
            .join(paths::src(&host.id, at(0)).trim_start_matches('/'));
        let first = host.src_dir(at(0)).map(drop);
        let again = host.src_dir(at(0)).map(drop);
        let modes = [
            fs::metadata(work.parent().unwrap()).unwrap().mode() & 0o7777,
            fs::metadata(&work).unwrap().mode() & 0o7777,
        ];
        fs::set_permissions(&work, fs::Permissions::from_mode(0o775)).unwrap();
        let loose = host.src_dir(at(0)).map(drop);
        fs::remove_dir(&work).unwrap();
        std::os::unix::fs::symlink("/", &work).unwrap();
        let link = host.src_dir(at(0)).map(drop);
        fs::remove_file(&work).unwrap();
        (first, again, modes, loose, link)
    });
    let (first, again, modes, loose, link) = got;
    assert_eq!(first, Ok(()));
    assert_eq!(again, Ok(()));
    assert_eq!(modes, [0o755, 0o755]);
    internal_stop(loose);
    internal_stop(link);
}

fn https(text: &str) -> PublicUrl {
    PublicUrl::try_from(text.to_owned()).unwrap()
}

fn commit() -> GitObjectId {
    "0123456789abcdef0123456789abcdef01234567".parse().unwrap()
}

fn tree() -> GitObjectId {
    "89abcdef0123456789abcdef0123456789abcdef".parse().unwrap()
}

/// A local file, a tarball and a git source.
fn announced_sources() -> Announced {
    Announced {
        sources: vec![
            AnnouncedSource {
                index: 0,
                kind: AnnouncedKind::Local {
                    name: "foo.patch".parse().unwrap(),
                },
            },
            AnnouncedSource {
                index: 1,
                kind: AnnouncedKind::File {
                    name: "foo.tar.gz".parse().unwrap(),
                    url: https("https://example.org/foo.tar.gz"),
                    sum: None,
                },
            },
            AnnouncedSource {
                index: 2,
                kind: AnnouncedKind::Git {
                    name: "foo".parse().unwrap(),
                    url: https("https://example.org/foo.git"),
                    fragment: GitRef::Commit(commit()),
                },
            },
        ],
        ..evaluated()
    }
}

fn fetched_sources() -> Vec<Fetched> {
    vec![
        Fetched::Git {
            index: 2,
            bundle_sha256: sha(b"bundle"),
            bundle_bytes: 6,
            commit: commit(),
            tree: tree(),
        },
        Fetched::File {
            index: 1,
            bytes: 7,
            sha256: sha(b"tarball"),
        },
    ]
}

#[test]
fn a_builds_sources_are_the_announced_remote_ones_as_b6_copied_them() {
    let fetched = fetched_sources();
    let sources = build_sources(&announced_sources(), Some(&fetched)).unwrap();
    assert_eq!(
        sources,
        [
            BuildSource::File {
                name: "foo.tar.gz".parse().unwrap(),
                sha256: sha(b"tarball"),
            },
            BuildSource::Git {
                index: 2,
                dir: "foo".parse().unwrap(),
                url: HttpsUrl::try_from("https://example.org/foo.git".to_owned()).unwrap(),
                fragment: GitRef::Commit(commit()),
                commit: commit().into(),
                tree: tree().into(),
                bundle_sha256: sha(b"bundle"),
            },
        ]
    );
    // No remote source: nothing fetched is needed.
    assert_eq!(build_sources(&evaluated(), None), Ok(vec![]));
}

#[test]
fn a_source_not_fetched_or_fetched_as_another_kind_stops() {
    let mut missing = fetched_sources();
    missing.remove(0);
    let mut swapped = fetched_sources();
    if let Fetched::File { index, .. } = &mut swapped[1] {
        *index = 2;
    }
    if let Fetched::Git { index, .. } = &mut swapped[0] {
        *index = 1;
    }
    for fetched in [Some(missing), Some(swapped), None] {
        let built = build_sources(&announced_sources(), fetched.as_ref());
        assert!(matches!(built, Err(Stop::Internal(_))), "{built:?}");
    }
}

#[test]
fn a_build_hands_its_fetched_sources_to_the_stage() {
    let script = vec![builds(0, &[(FILE, PACKAGE)])];
    let (ended, log) = bench(&[node()], script, &[(FILE, answer("foo"))], |host| {
        ready(host, true);
        host.steps.announced.insert(0, announced_sources());
        host.steps.fetched.insert(
            0,
            FetchedNode {
                sources: fetched_sources(),
            },
        );
        host.build_step(&cut(host), at(0), None)
    });
    assert_eq!(ended, Ok(()));
    let StagePlan::Build(plan) = &log.borrow()[0].plan else {
        panic!()
    };
    assert_eq!(plan.sources.len(), 2);
}

/// `Build(0)` relays `lines`, then fails as a failed step does.
fn fails_saying(lines: &[&str]) -> Scripted {
    Scripted {
        step: Step::Build(at(0)),
        lines: lines.iter().map(|line| (*line).to_owned()).collect(),
        files: vec![],
        ended: Err(Stop::Refused(Box::new(AurRefusal {
            code: AurRefusalCode::BuildFailed,
            detail: AurDetail {
                reason: Some(AurReason::StepFailed),
                step: Some(BuildStep::Build),
                node: Some(0),
                ..AurDetail::default()
            },
        }))),
    }
}

const RESOLVE: &str = "curl: (6) Could not resolve host: github.com";

/// An offline build that failed with a network sign in its output ends
/// `build_failed`, `network_suspected` (9.5): the step, the
/// node, and the line as the detail's text; every line still relayed.
#[test]
fn an_offline_build_that_reached_for_the_network_is_network_suspected() {
    let script = vec![fails_saying(&["==> Starting build()...", RESOLVE])];
    let (ended, sent) = with_host(
        "aur-verb-build-netsign",
        &[node()],
        b"",
        FakeContainers::new(script),
        checks(&[]),
        |host| {
            ready(host, true);
            host.build_step(&cut(host), at(0), None)
        },
    );
    let Err(Stop::Refused(refusal)) = ended else {
        panic!("{ended:?}")
    };
    assert_eq!(refusal.code, AurRefusalCode::BuildFailed);
    assert_eq!(refusal.detail.reason, Some(AurReason::NetworkSuspected));
    assert_eq!(refusal.detail.step, Some(BuildStep::Build));
    assert_eq!(refusal.detail.node, Some(0));
    assert_eq!(
        refusal.detail.text.as_ref().map(|t| t.as_str()),
        Some(RESOLVE)
    );
    let relayed: Vec<&str> = sent
        .iter()
        .filter_map(|message| match message {
            AurHelperMessage::Line(line) => Some(line.text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(relayed, ["==> Starting build()...", RESOLVE]);
}

/// Without a sign, or with the network ticked, a failed build stays
/// `step_failed`.
#[test]
fn a_build_without_a_sign_or_with_the_network_stays_step_failed() {
    let (ended, _) = bench(
        &[node()],
        vec![fails_saying(&["error: linker `cc` not found"])],
        &[],
        |host| {
            ready(host, true);
            host.build_step(&cut(host), at(0), None)
        },
    );
    assert_eq!(
        refusal(ended),
        (AurRefusalCode::BuildFailed, Some(AurReason::StepFailed))
    );

    let mut ticked = node();
    ticked.network = true;
    let (ended, _) = bench(&[ticked], vec![fails_saying(&[RESOLVE])], &[], |host| {
        ready(host, true);
        let optin = OptinNetns::checked(
            host.id.clone(),
            at(0),
            NetnsCookie::of(7),
            ResolvConf::of(&host.id),
        );
        host.build_step(&cut(host), at(0), Some(&optin))
    });
    assert_eq!(
        refusal(ended),
        (AurRefusalCode::BuildFailed, Some(AurReason::StepFailed))
    );
}
