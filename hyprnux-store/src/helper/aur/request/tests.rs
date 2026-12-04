use super::super::protocol::{AurAssumed, RequestBuiltFile, RequestNode, RequestRecipeFile};
use super::*;

const SHA: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const ID: &str = "0123456789abcdef";
const PACKAGE_FILE: &str = "foo-1.0-1-x86_64.pkg.tar.zst";

/// Bases and file names a request must never carry: paths, options,
/// whitespace, control characters, globs, shell and non-ASCII text.
const HOSTILE: &[&str] = &[
    "", ".", "..", "../x", "a/b", "/etc", "-rf", "--x", "a b", "a\tb", "a\nb", "a\0b", "a*", "a?",
    "[a]", "$(id)", "`id`", "a;b", "a|b", "a'b", "a\"b", "a\\b", "é", "a:b", "a=b", "~a",
];

fn file(name: &str, size: u64) -> RequestRecipeFile {
    RequestRecipeFile {
        name: name.into(),
        size,
        sha256: SHA.into(),
    }
}

fn recipe() -> Vec<RequestRecipeFile> {
    vec![file("PKGBUILD", 100), file(".SRCINFO", 50)]
}

fn node(base: &str, aur_deps: &[u64]) -> RequestNode {
    RequestNode {
        base: base.into(),
        aur_deps: aur_deps.to_vec(),
        network: false,
        ignore_arch: false,
        files: recipe(),
    }
}

fn build(nodes: Vec<RequestNode>) -> AurRequest {
    AurRequest {
        verb: "build".into(),
        scope: "system".into(),
        build: Some(RequestBuild { nodes }),
        built: None,
        local: None,
        assumed: AurAssumed::default(),
    }
}

fn built_file(name: &str) -> RequestBuiltFile {
    RequestBuiltFile {
        name: name.into(),
        sha256: SHA.into(),
    }
}

fn install_aur(build: &str, files: Vec<RequestBuiltFile>) -> AurRequest {
    AurRequest {
        verb: "install_aur".into(),
        scope: "system".into(),
        build: None,
        built: Some(RequestBuilt {
            build: build.into(),
            files,
        }),
        local: None,
        assumed: AurAssumed::default(),
    }
}

fn checked(family: Family, request: &AurRequest) -> Result<ValidBody, AurInvalid> {
    check_body(check_entry(family, request)?)
}

fn build_of(nodes: Vec<RequestNode>) -> Result<ValidBody, AurInvalid> {
    checked(Family::Build, &build(nodes))
}

fn names(count: usize) -> Vec<String> {
    (0..count).map(|index| format!("n{index}")).collect()
}

/// Nodes named `n0`…, each depending on the listed indexes.
fn graph(deps: &[&[u64]]) -> Vec<RequestNode> {
    names(deps.len())
        .iter()
        .zip(deps)
        .map(|(name, deps)| node(name, deps))
        .collect()
}

#[test]
fn a_good_build_is_read_into_its_types() {
    let mut nodes = graph(&[&[1, 2], &[2], &[]]);
    nodes[2].network = true;
    nodes[1].files.push(file("fix.patch", 7));
    let request = build(nodes);
    let body = check_entry(Family::Build, &request).unwrap();
    assert!(body.wants_network());
    let ValidBody::Build(nodes) = check_body(body).unwrap() else {
        panic!("not a build");
    };
    assert_eq!(nodes.len(), 3);
    assert_eq!(nodes[0].base.as_str(), "n0");
    assert_eq!(
        nodes[0]
            .aur_deps
            .iter()
            .map(|dep| dep.get())
            .collect::<Vec<_>>(),
        [1, 2]
    );
    assert!(!nodes[0].network && nodes[2].network);
    assert_eq!(nodes[1].files[2].name.as_str(), "fix.patch");
    assert_eq!(nodes[1].files[2].size, 7);
    assert_eq!(nodes[1].files[2].sha256.to_hex(), SHA);
    assert!(!check_entry(Family::Build, &build(graph(&[&[]])))
        .unwrap()
        .wants_network());
}

#[test]
fn a_good_install_aur_is_read_into_its_types() {
    let request = install_aur(
        ID,
        vec![built_file(PACKAGE_FILE), built_file("b-2-1-any.pkg.tar.xz")],
    );
    let body = check_entry(Family::InstallAur, &request).unwrap();
    assert!(!body.wants_network());
    let ValidBody::InstallAur { build, files } = check_body(body).unwrap() else {
        panic!("not an install");
    };
    assert_eq!(build.as_str(), ID);
    assert_eq!(files[0].name.as_str(), PACKAGE_FILE);
    assert_eq!(files[1].sha256.to_hex(), SHA);
}

#[test]
fn the_scope_is_checked_first() {
    let mut request = build(vec![]);
    request.verb = "remove".into();
    request.built = Some(RequestBuilt {
        build: "x".into(),
        files: vec![],
    });
    for scope in ["user", "", "System", "system ", "../system"] {
        request.scope = scope.into();
        assert_eq!(check_entry(Family::Build, &request), Err(AurInvalid::Scope));
        assert_eq!(
            AurInvalid::Scope.refusal(),
            AurRefusal {
                code: AurRefusalCode::Scope,
                detail: AurDetail::default()
            }
        );
    }
}

#[test]
fn each_entry_point_takes_its_own_verb_and_body_only() {
    let good_build = build(graph(&[&[]]));
    let good_install = install_aur(ID, vec![built_file(PACKAGE_FILE)]);
    for verb in [
        "install",
        "remove",
        "sysupgrade",
        "unlock",
        "install-aur",
        "Build",
        "",
    ] {
        let mut request = good_build.clone();
        request.verb = verb.into();
        assert_eq!(
            check_entry(Family::Build, &request),
            Err(AurInvalid::Verb),
            "{verb}"
        );
    }
    // Each one's verb sent to the other.
    assert_eq!(
        check_entry(Family::Build, &good_install),
        Err(AurInvalid::Verb)
    );
    assert_eq!(
        check_entry(Family::InstallAur, &good_build),
        Err(AurInvalid::Verb)
    );
    // A protocol 1 entry point takes no AUR request, even of its own verb.
    for family in Family::PROTOCOL_1 {
        let mut request = good_build.clone();
        request.verb = family.verb().into();
        assert_eq!(
            check_entry(family, &request),
            Err(AurInvalid::Verb),
            "{family:?}"
        );
    }
    // No body, the other verb's, or both.
    let mut request = good_build.clone();
    request.build = None;
    assert_eq!(check_entry(Family::Build, &request), Err(AurInvalid::Body));
    request.built = good_install.built.clone();
    assert_eq!(check_entry(Family::Build, &request), Err(AurInvalid::Body));
    request.build = good_build.build.clone();
    assert_eq!(check_entry(Family::Build, &request), Err(AurInvalid::Body));
    let mut request = good_install.clone();
    request.build = good_build.build.clone();
    assert_eq!(
        check_entry(Family::InstallAur, &request),
        Err(AurInvalid::Body)
    );
    request.built = None;
    assert_eq!(
        check_entry(Family::InstallAur, &request),
        Err(AurInvalid::Body)
    );
    request.build = None;
    assert_eq!(
        check_entry(Family::InstallAur, &request),
        Err(AurInvalid::Body)
    );
}

#[test]
fn a_build_has_one_to_eight_nodes() {
    assert_eq!(build_of(vec![]), Err(AurInvalid::NodeCount));
    // A chain no deeper than two edges: node 0 depends on all the others.
    let all: Vec<u64> = (1..MAX_NODES as u64).collect();
    let mut deps: Vec<&[u64]> = vec![&all];
    deps.resize(MAX_NODES, &[]);
    assert!(build_of(graph(&deps)).is_ok());
    let all: Vec<u64> = (1..=MAX_NODES as u64).collect();
    let mut deps: Vec<&[u64]> = vec![&all];
    deps.resize(MAX_NODES + 1, &[]);
    assert_eq!(build_of(graph(&deps)), Err(AurInvalid::NodeCount));
}

#[test]
fn every_base_is_an_aur_base_once() {
    for &bad in HOSTILE {
        let nodes = vec![node("good", &[1]), node(bad, &[])];
        assert_eq!(
            build_of(nodes),
            Err(AurInvalid::BadBase { node: 1 }),
            "{bad:?}"
        );
    }
    assert_eq!(
        build_of(vec![node(&"a".repeat(256), &[])]),
        Err(AurInvalid::BadBase { node: 0 })
    );
    assert_eq!(
        build_of(vec![node("foo", &[1]), node("foo", &[])]),
        Err(AurInvalid::DuplicateBase { node: 1 })
    );
}

#[test]
fn every_dependency_is_another_node_once() {
    for deps in [&[0][..], &[3], &[u64::MAX], &[1, 1]] {
        let nodes = vec![node("a", deps), node("b", &[]), node("c", &[1])];
        assert_eq!(
            build_of(nodes),
            Err(AurInvalid::BadDep { node: 0 }),
            "{deps:?}"
        );
    }
    // Any node, not only the first.
    assert_eq!(
        build_of(graph(&[&[1, 2], &[], &[2]])),
        Err(AurInvalid::BadDep { node: 2 })
    );
}

#[test]
fn a_cycle_is_refused_with_its_chain() {
    assert_eq!(
        build_of(graph(&[&[1], &[0]])),
        Err(AurInvalid::Cycle {
            chain: vec![0, 1, 0]
        })
    );
    assert_eq!(
        build_of(graph(&[&[1], &[2], &[1]])),
        Err(AurInvalid::Cycle {
            chain: vec![1, 2, 1]
        })
    );
    let refusal = AurInvalid::Cycle {
        chain: vec![0, 1, 0],
    }
    .refusal();
    assert_eq!(refusal.code, AurRefusalCode::Request);
    assert_eq!(refusal.detail.reason, Some(AurReason::Cycle));
    assert_eq!(
        refusal.detail.chain.map(Bounded::into_vec),
        Some(vec![0, 1, 0])
    );
    assert_eq!(refusal.detail.node, Some(0));
}

#[test]
fn a_node_three_edges_deep_is_refused_never_cut() {
    assert!(build_of(graph(&[&[1], &[2], &[]])).is_ok());
    assert_eq!(
        build_of(graph(&[&[1], &[2], &[3], &[]])),
        Err(AurInvalid::TooDeep {
            chain: vec![0, 1, 2, 3]
        })
    );
    // Reached shallow by one path and deep by another: still refused.
    assert_eq!(
        build_of(graph(&[&[3, 1], &[2], &[3], &[]])),
        Err(AurInvalid::TooDeep {
            chain: vec![0, 1, 2, 3]
        })
    );
    let refusal = AurInvalid::TooDeep {
        chain: vec![0, 1, 2, 3],
    }
    .refusal();
    assert_eq!(refusal.detail.reason, Some(AurReason::TooDeep));
    assert_eq!(refusal.detail.node, Some(3));
}

#[test]
fn every_node_is_reached_from_node_0() {
    assert_eq!(
        build_of(graph(&[&[], &[]])),
        Err(AurInvalid::Unreachable { node: 1 })
    );
    assert_eq!(
        build_of(graph(&[&[1], &[], &[1]])),
        Err(AurInvalid::Unreachable { node: 2 })
    );
}

#[test]
fn a_recipe_has_one_to_thirty_two_files() {
    let with_files = |files: Vec<RequestRecipeFile>| {
        let mut nodes = graph(&[&[1], &[]]);
        nodes[1].files = files;
        build_of(nodes)
    };
    assert_eq!(
        with_files(vec![]),
        Err(AurInvalid::FileCount { node: Some(1) })
    );
    let mut files = recipe();
    files.extend((2..RECIPE_FILES_MAX).map(|index| file(&format!("f{index}"), 1)));
    assert!(with_files(files.clone()).is_ok());
    files.push(file("one-more", 1));
    assert_eq!(
        with_files(files),
        Err(AurInvalid::FileCount { node: Some(1) })
    );
}

#[test]
fn every_recipe_file_is_a_plain_name_once() {
    let long = "a".repeat(129);
    for &bad in HOSTILE
        .iter()
        .chain(&[".git/config", "src/x", long.as_str()])
    {
        let mut nodes = graph(&[&[]]);
        nodes[0].files.push(file(bad, 1));
        assert_eq!(
            build_of(nodes),
            Err(AurInvalid::BadFileName {
                node: Some(0),
                file: 2
            }),
            "{bad:?}"
        );
    }
    assert_eq!(
        build_of(vec![RequestNode {
            files: vec![
                file("PKGBUILD", 1),
                file(".SRCINFO", 1),
                file("PKGBUILD", 1)
            ],
            ..node("a", &[])
        }]),
        Err(AurInvalid::DuplicateFile {
            node: Some(0),
            file: 2
        })
    );
    // Names are compared as they are: another case is another file.
    assert!(build_of(vec![RequestNode {
        files: vec![
            file("PKGBUILD", 1),
            file(".SRCINFO", 1),
            file("pkgbuild", 1)
        ],
        ..node("a", &[])
    }])
    .is_ok());
}

#[test]
fn a_recipe_file_is_at_most_256_kib_and_a_recipe_2_mib() {
    let sized = |sizes: &[u64]| {
        let mut files = recipe();
        files.extend(
            sizes
                .iter()
                .enumerate()
                .map(|(index, &size)| file(&format!("f{index}"), size)),
        );
        build_of(vec![RequestNode {
            files,
            ..node("a", &[])
        }])
    };
    assert!(sized(&[RECIPE_FILE_MAX_BYTES]).is_ok());
    assert_eq!(
        sized(&[RECIPE_FILE_MAX_BYTES + 1]),
        Err(AurInvalid::FileTooLarge { node: 0, file: 2 })
    );
    assert_eq!(
        sized(&[u64::MAX]),
        Err(AurInvalid::FileTooLarge { node: 0, file: 2 })
    );
    // The node's files together: the recipe's 150 bytes, seven full files
    // and the rest, exactly the cap.
    let full = (RECIPE_NODE_MAX_BYTES - 150) / RECIPE_FILE_MAX_BYTES;
    let mut sizes = vec![RECIPE_FILE_MAX_BYTES; full as usize];
    sizes.push(RECIPE_NODE_MAX_BYTES - 150 - full * RECIPE_FILE_MAX_BYTES);
    assert!(sized(&sizes).is_ok());
    *sizes.last_mut().unwrap() += 1;
    assert_eq!(sized(&sizes), Err(AurInvalid::RecipeTooLarge { node: 0 }));
    // Thirty files at the cap never overflow the sum.
    assert_eq!(
        sized(&[RECIPE_FILE_MAX_BYTES; RECIPE_FILES_MAX - 2]),
        Err(AurInvalid::RecipeTooLarge { node: 0 })
    );
}

#[test]
fn every_recipe_sha256_is_64_lowercase_hex_digits() {
    for bad in [
        "",
        "abc",
        &SHA.to_uppercase(),
        &SHA[1..],
        &format!("{SHA}0"),
        &format!("{}g", &SHA[1..]),
        &format!(" {}", &SHA[1..]),
    ] {
        let mut nodes = graph(&[&[]]);
        nodes[0].files[1].sha256 = bad.to_string();
        assert_eq!(
            build_of(nodes),
            Err(AurInvalid::BadSha256 {
                node: Some(0),
                file: 1
            }),
            "{bad:?}"
        );
    }
}

#[test]
fn a_recipe_has_its_pkgbuild_and_its_srcinfo() {
    for required in REQUIRED_FILES {
        let mut nodes = graph(&[&[]]);
        nodes[0].files.retain(|file| file.name != required);
        nodes[0].files.push(file("other", 1));
        assert_eq!(build_of(nodes), Err(AurInvalid::MissingFile { node: 0 }));
    }
}

#[test]
fn install_aur_names_its_build_and_one_to_eight_package_files() {
    let check = |build: &str, files: Vec<RequestBuiltFile>| {
        checked(Family::InstallAur, &install_aur(build, files))
    };
    let one = || vec![built_file(PACKAGE_FILE)];
    for bad in [
        "",
        "abc",
        "0123456789ABCDEF",
        "../0123456789abcdef",
        &"a".repeat(65),
    ] {
        assert_eq!(check(bad, one()), Err(AurInvalid::BadBuildId), "{bad:?}");
    }
    assert_eq!(check(ID, vec![]), Err(AurInvalid::FileCount { node: None }));
    let many: Vec<_> = (0..BUILT_FILES_MAX)
        .map(|index| built_file(&format!("p{index}-1-1-x86_64.pkg.tar.zst")))
        .collect();
    assert!(check(ID, many.clone()).is_ok());
    let mut more = many;
    more.push(built_file("p9-1-1-x86_64.pkg.tar.zst"));
    assert_eq!(check(ID, more), Err(AurInvalid::FileCount { node: None }));
    for &bad in HOSTILE.iter().chain(&[
        "foo.tar",
        "foo.pkg.tar.gz",
        ".pkg.tar.zst",
        "a/b.pkg.tar.zst",
    ]) {
        assert_eq!(
            check(ID, vec![built_file(PACKAGE_FILE), built_file(bad)]),
            Err(AurInvalid::BadFileName {
                node: None,
                file: 1
            }),
            "{bad:?}"
        );
    }
    assert_eq!(
        check(ID, vec![built_file(PACKAGE_FILE), built_file(PACKAGE_FILE)]),
        Err(AurInvalid::DuplicateFile {
            node: None,
            file: 1
        })
    );
    let mut files = one();
    files[0].sha256 = SHA.to_uppercase();
    assert_eq!(
        check(ID, files),
        Err(AurInvalid::BadSha256 {
            node: None,
            file: 0
        })
    );
}

#[test]
fn every_invalid_request_is_a_request_refusal_with_its_word() {
    let cases = [
        (AurInvalid::Verb, AurReason::WrongVerb, None, None),
        (AurInvalid::Body, AurReason::WrongBody, None, None),
        (AurInvalid::NodeCount, AurReason::NodeCount, None, None),
        (
            AurInvalid::BadBase { node: 1 },
            AurReason::BadBase,
            Some(1),
            None,
        ),
        (
            AurInvalid::DuplicateBase { node: 2 },
            AurReason::DuplicateBase,
            Some(2),
            None,
        ),
        (
            AurInvalid::BadDep { node: 3 },
            AurReason::BadDep,
            Some(3),
            None,
        ),
        (
            AurInvalid::Unreachable { node: 4 },
            AurReason::Unreachable,
            Some(4),
            None,
        ),
        (
            AurInvalid::FileCount { node: None },
            AurReason::FileCount,
            None,
            None,
        ),
        (
            AurInvalid::BadFileName {
                node: Some(1),
                file: 5,
            },
            AurReason::BadFileName,
            Some(1),
            Some(5),
        ),
        (
            AurInvalid::DuplicateFile {
                node: None,
                file: 6,
            },
            AurReason::DuplicateFile,
            None,
            Some(6),
        ),
        (
            AurInvalid::FileTooLarge { node: 0, file: 7 },
            AurReason::FileTooLarge,
            Some(0),
            Some(7),
        ),
        (
            AurInvalid::BadSha256 {
                node: Some(2),
                file: 0,
            },
            AurReason::BadSha256,
            Some(2),
            Some(0),
        ),
        (
            AurInvalid::RecipeTooLarge { node: 5 },
            AurReason::RecipeTooLarge,
            Some(5),
            None,
        ),
        (
            AurInvalid::MissingFile { node: 6 },
            AurReason::MissingFile,
            Some(6),
            None,
        ),
        (AurInvalid::BadBuildId, AurReason::BadBuildId, None, None),
    ];
    for (invalid, reason, node, file) in cases {
        assert_eq!(
            invalid.refusal(),
            AurRefusal {
                code: AurRefusalCode::Request,
                detail: AurDetail {
                    reason: Some(reason),
                    node,
                    file,
                    ..AurDetail::default()
                },
            },
            "{invalid:?}"
        );
    }
}
