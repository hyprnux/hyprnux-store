//! B5 on the bench: the reviewed `.SRCINFO` read back and checked, and
//! each rule that needs the request.

use std::collections::VecDeque;

use super::super::shared::AnnouncedSource;
use super::super::testing::*;
use super::*;
use crate::helper::aur::build::checks::fake::FakeChecks;
use crate::helper::aur::build::runner::fake::FakeContainers;
use crate::helper::aur::request::BuildNode;
use crate::ident::GitRef;
use crate::url::PublicUrl;

const LIST: &[u8] = include_bytes!("../../../../../../data/helper/protected-packages.json");

fn n(index: usize) -> NodeIndex {
    NodeIndex::new(index).unwrap()
}

fn url(text: &str) -> PublicUrl {
    PublicUrl::try_from(text.to_string()).unwrap()
}

fn local(index: usize, name: &str) -> AnnouncedSource {
    AnnouncedSource {
        index,
        kind: AnnouncedKind::Local {
            name: name.parse().unwrap(),
        },
    }
}

fn file(index: usize, name: &str) -> AnnouncedSource {
    AnnouncedSource {
        index,
        kind: AnnouncedKind::File {
            name: name.parse().unwrap(),
            url: url(&format!("https://example.org/{name}")),
            sum: None,
        },
    }
}

fn git(index: usize) -> AnnouncedSource {
    AnnouncedSource {
        index,
        kind: AnnouncedKind::Git {
            name: format!("repo{index}").parse().unwrap(),
            url: url(&format!("https://example.org/repo{index}.git")),
            fragment: GitRef::Default,
        },
    }
}

fn announced(base: &str, sources: Vec<AnnouncedSource>) -> Announced {
    Announced {
        base: base.parse().unwrap(),
        version: "1-1".parse().unwrap(),
        pkgnames: vec![base.parse().unwrap()],
        sources,
        needs: vec![],
        fetchers: vec![],
        builds_here: true,
        installs: vec![],
    }
}

fn node_of(base: &str, ignore_arch: bool) -> BuildNode {
    BuildNode {
        base: base.parse().unwrap(),
        ignore_arch,
        ..node()
    }
}

/// Installs the shipped protected list in the host's sandbox.
fn install_list<F: AsFd, W: Write>(host: &RealHost<'_, F, W>) {
    use std::os::unix::fs::PermissionsExt;
    let base = host.root.base();
    let dir = base.join("usr/lib/hyprnux-store");
    std::fs::create_dir_all(&dir).unwrap();
    for part in ["usr", "usr/lib", "usr/lib/hyprnux-store"] {
        let mode = std::fs::Permissions::from_mode(0o755);
        std::fs::set_permissions(base.join(part), mode).unwrap();
    }
    let list = dir.join("protected-packages.json");
    std::fs::write(&list, LIST).unwrap();
    std::fs::set_permissions(&list, std::fs::Permissions::from_mode(0o644)).unwrap();
}

/// Runs B5 on each of `order` on a host of `nodes`, the checker answering
/// `answers` in turn, the protected list installed when `list`. Returns
/// each end, what was handed on, and what the checker read.
fn announce(
    label: &str,
    nodes: &[BuildNode],
    answers: Vec<Result<Announced, Stop>>,
    order: &[usize],
    list: bool,
) -> (Vec<Result<Announced, Stop>>, Vec<usize>) {
    let checks = FakeChecks {
        srcinfo: VecDeque::from(answers),
        ..FakeChecks::default()
    };
    let (got, _) = with_host(label, nodes, b"", FakeContainers::new([]), checks, |host| {
        if list {
            install_list(host);
        }
        let ends: Vec<_> = order.iter().map(|&i| host.announce_step(n(i))).collect();
        (ends, host.steps.announced.keys().copied().collect())
    });
    got
}

fn one(answer: Announced) -> Result<Announced, Stop> {
    let (mut ends, _) = announce("aur-announce", &[node()], vec![Ok(answer)], &[0], true);
    ends.remove(0)
}

fn refusal(end: Result<Announced, Stop>) -> AurRefusal {
    match end {
        Err(Stop::Refused(refusal)) => *refusal,
        other => panic!("{other:?}"),
    }
}

fn check_at(
    reason: AurReason,
    node: u32,
    source: Option<u32>,
) -> (AurRefusalCode, Option<AurReason>, Option<u32>, Option<u32>) {
    (AurRefusalCode::BuildCheck, Some(reason), Some(node), source)
}

fn said(
    end: Result<Announced, Stop>,
) -> (AurRefusalCode, Option<AurReason>, Option<u32>, Option<u32>) {
    let refusal = refusal(end);
    (
        refusal.code,
        refusal.detail.reason,
        refusal.detail.node,
        refusal.detail.source,
    )
}

/// The checker reads node 0's `.SRCINFO` as B2 wrote it, its sha256 the
/// reviewed one (any other bytes would be `recipe_changed`).
#[test]
fn the_reviewed_srcinfo_is_read_and_its_reading_handed_on() {
    let want = announced(
        "foo",
        vec![local(0, "PKGBUILD"), file(1, "foo.tar.gz"), git(2)],
    );
    let checks = FakeChecks {
        srcinfo: [Ok(want.clone())].into(),
        ..FakeChecks::default()
    };
    let ((end, handed), _) = with_host(
        "aur-announce-reads",
        &[node()],
        b"",
        FakeContainers::new([]),
        checks,
        |host| {
            install_list(host);
            let end = host.announce_step(n(0));
            (end, host.steps.announced.get(&0).cloned())
        },
    );
    assert_eq!(end, Ok(want.clone()));
    assert_eq!(handed, Some(want));
}

#[test]
fn a_srcinfo_changed_since_b2_is_never_read() {
    let checks = FakeChecks {
        srcinfo: [Ok(announced("foo", vec![]))].into(),
        ..FakeChecks::default()
    };
    let (end, _) = with_host(
        "aur-announce-changed",
        &[node()],
        b"",
        FakeContainers::new([]),
        checks,
        |host| {
            install_list(host);
            let work = host.folders_made().unwrap().work().path().to_owned();
            std::fs::write(work.join("recipe/0/.SRCINFO"), b"pkgbase = evil\n").unwrap();
            host.announce_step(n(0))
        },
    );
    assert_eq!(said(end), check_at(AurReason::RecipeChanged, 0, None));
}

#[test]
fn another_base_is_base_mismatch() {
    assert_eq!(
        said(one(announced("bar", vec![]))),
        check_at(AurReason::BaseMismatch, 0, None)
    );
}

/// `!builds_here && !ignore_arch` is `architecture`; `builds_here &&
/// ignore_arch` is a request the app should not send; the two others pass.
#[test]
fn the_architecture_rule_follows_the_node_s_choice() {
    for (builds_here, ignore_arch, want) in [
        (true, false, None),
        (false, true, None),
        (
            false,
            false,
            Some((AurRefusalCode::BuildCheck, Some(AurReason::Architecture))),
        ),
        (true, true, Some((AurRefusalCode::Request, None))),
    ] {
        let mut answer = announced("foo", vec![]);
        answer.builds_here = builds_here;
        let (mut ends, handed) = announce(
            "aur-announce-arch",
            &[node_of("foo", ignore_arch)],
            vec![Ok(answer)],
            &[0],
            true,
        );
        let end = ends.remove(0);
        match want {
            None => {
                assert!(end.is_ok(), "{builds_here} {ignore_arch}: {end:?}");
                assert_eq!(handed, [0]);
            }
            Some((code, reason)) => {
                let refusal = refusal(end);
                assert_eq!((refusal.code, refusal.detail.reason), (code, reason));
                assert_eq!(refusal.detail.node, Some(0));
                assert!(handed.is_empty());
            }
        }
    }
}

#[test]
fn a_local_source_must_be_a_reviewed_file() {
    assert_eq!(
        said(one(announced(
            "foo",
            vec![local(0, "PKGBUILD"), local(1, "fix.patch")]
        ))),
        check_at(AurReason::NotInRecipe, 0, Some(1))
    );
}

#[test]
fn no_download_is_saved_under_a_recipe_file_s_name() {
    assert_eq!(
        said(one(announced("foo", vec![file(0, "PKGBUILD")]))),
        check_at(AurReason::UnsupportedSource, 0, Some(0))
    );
}

#[test]
fn at_most_16_git_sources_in_the_whole_build() {
    let gits = |count: usize| (0..count).map(git).collect::<Vec<_>>();
    let nodes = [node_of("foo", false), node_of("bar", false)];
    let (ends, handed) = announce(
        "aur-announce-git-cap",
        &nodes,
        vec![
            Ok(announced("foo", gits(10))),
            Ok(announced("bar", gits(6))),
        ],
        &[0, 1],
        true,
    );
    assert!(ends.iter().all(Result::is_ok), "{ends:?}");
    assert_eq!(handed, [0, 1]);
    let (mut ends, handed) = announce(
        "aur-announce-git-cap",
        &nodes,
        vec![
            Ok(announced("foo", gits(10))),
            Ok(announced("bar", gits(7))),
        ],
        &[0, 1],
        true,
    );
    assert_eq!(
        said(ends.remove(1)),
        check_at(AurReason::TooManySources, 1, None)
    );
    assert_eq!(handed, [0]);
}

#[test]
fn a_protected_package_name_refuses_early() {
    let mut answer = announced("foo", vec![]);
    answer.pkgnames.push("hyprland".parse().unwrap());
    let refusal = refusal(one(answer));
    assert_eq!(refusal.code, AurRefusalCode::Protected);
    assert_eq!(refusal.detail.name.unwrap().as_str(), "hyprland");
    assert_eq!(refusal.detail.route, Some(Route::OtherRepository));
    assert_eq!(refusal.detail.node, Some(0));
}

#[test]
fn no_protected_list_no_announce() {
    let (mut ends, handed) = announce(
        "aur-announce-no-list",
        &[node()],
        vec![Ok(announced("foo", vec![]))],
        &[0],
        false,
    );
    let refusal = refusal(ends.remove(0));
    assert_eq!(
        (refusal.code, refusal.detail.reason),
        (
            AurRefusalCode::UnsafeInstall,
            Some(AurReason::ProtectedList)
        )
    );
    assert!(handed.is_empty());
}

/// A checker refusal says which node it was for.
#[test]
fn a_checker_refusal_names_its_node() {
    let nodes = [node_of("foo", false), node_of("bar", false)];
    let (mut ends, _) = announce(
        "aur-announce-checker",
        &nodes,
        vec![
            Ok(announced("foo", vec![])),
            Err(Stop::check(AurReason::Checker)),
        ],
        &[0, 1],
        true,
    );
    assert_eq!(said(ends.remove(1)), check_at(AurReason::Checker, 1, None));
}

#[test]
fn a_node_is_announced_once() {
    let (mut ends, _) = announce(
        "aur-announce-twice",
        &[node()],
        vec![Ok(announced("foo", vec![])), Ok(announced("foo", vec![]))],
        &[0, 0],
        true,
    );
    assert!(matches!(ends.remove(1), Err(Stop::Internal(_))));
}

/// Node 0 with the reviewed `PKGBUILD`, `.SRCINFO` and `extra`, and its
/// recipe bytes in that order.
fn node_with(extra: &[(&str, &[u8])]) -> (BuildNode, Vec<u8>) {
    use crate::helper::aur::request::RecipeFile;
    use sha2::{Digest, Sha256};
    let mut node = node();
    let mut bytes = recipe();
    for (name, data) in extra {
        node.files.push(RecipeFile {
            name: name.parse().unwrap(),
            size: data.len() as u64,
            sha256: crate::ident::Sha256Hex::from_bytes(Sha256::digest(data).into()),
        });
        bytes.extend_from_slice(data);
    }
    (node, bytes)
}

/// B5 on node 0 holding `extra`, the checker answering `answer`.
fn announce_with(
    label: &str,
    extra: &[(&str, &[u8])],
    answer: Announced,
) -> Result<Announced, Stop> {
    let (node, bytes) = node_with(extra);
    let checks = FakeChecks {
        srcinfo: [Ok(answer)].into(),
        ..FakeChecks::default()
    };
    let (end, _) = with_host_recipes(
        label,
        &[node],
        &[bytes],
        b"",
        FakeContainers::new([]),
        checks,
        |host| {
            install_list(host);
            host.announce_step(n(0))
        },
    );
    end
}

fn with_install(file: &str) -> Announced {
    Announced {
        installs: vec![crate::aurcheck::answer::PackageInstall {
            pkgname: "foo".parse().unwrap(),
            file: file.parse().unwrap(),
        }],
        ..announced("foo", vec![])
    }
}

/// The file an `install` names runs as root: it must be a reviewed file
/// of the recipe, and text, whatever its name (`foo.dat` here). A byte
/// that is not UTF-8 in a comment, or a NUL, refuses before anything is
/// fetched or built.
#[test]
fn an_install_script_must_be_a_reviewed_text_file() {
    let script: &[u8] = b"#!/bin/bash\npost_install() { :; }\n";
    let want = with_install("foo.dat");
    assert_eq!(
        announce_with("aur-announce-install", &[("foo.dat", script)], want.clone()),
        Ok(want)
    );
    for bad in [
        &b"#!/bin/bash\n# caf\xe9\npost_install() { :; }\n"[..],
        b"post_install() { :; }\n\0",
    ] {
        assert_eq!(
            said(announce_with(
                "aur-announce-install-binary",
                &[("foo.dat", bad)],
                with_install("foo.dat"),
            )),
            check_at(AurReason::InstallScriptNotText, 0, None)
        );
    }
    assert_eq!(
        said(announce_with(
            "aur-announce-install-missing",
            &[("foo.dat", script)],
            with_install("other.sh"),
        )),
        check_at(AurReason::InstallScriptUnreviewed, 0, None)
    );
}
