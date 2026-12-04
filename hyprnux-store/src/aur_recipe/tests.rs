//! The recipe layer end to end on `.SRCINFO` fixtures
//! (`tests/fixtures/aur/srcinfo/`, see its `PROVENANCE.md`) and on
//! hostile inputs built here.

use std::path::Path;

use crate::backend::pacman::vercmp::Depend;
use crate::i18n::keys::{self, Key};
use crate::ident::PackageName;
use crate::url::Url;

use super::deps::{MAX_AUR_DEPTH, MAX_PLAN_NODES};
use super::policy::{every_recipe_refusal, every_refusal};
use super::policy::{MAX_GIT_SOURCES, MAX_REMOTE_SOURCES};
use super::source::{GitRef, SourceKind};
use super::srcinfo::{
    DepKind, ErrorKind, SRCINFO_MAX_BYTES, SRCINFO_MAX_LINE, SRCINFO_MAX_PACKAGES,
    SRCINFO_MAX_VALUES,
};
use super::sum::{Checksum, SumAlgo};
use super::*;

macro_rules! fixture {
    ($name:literal) => {
        Srcinfo::parse(include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/aur/srcinfo/",
            $name
        )))
        .unwrap_or_else(|why| panic!("{}: {why}", $name))
    };
}

const FIXTURES: &[&str] = &[
    "PROVENANCE.md",
    "git-protocol-handmade.SRCINFO",
    "http-handmade.SRCINFO",
    "paru.SRCINFO",
    "skip-handmade.SRCINFO",
    "split-handmade.SRCINFO",
    "ttf-ms-fonts.SRCINFO",
    "yay-bin.SRCINFO",
    "yay-git.SRCINFO",
];

fn file(name: &str) -> RecipeFileName {
    name.parse().unwrap()
}

fn source_name(name: &str) -> SourceFileName {
    name.parse().unwrap()
}

const COMMIT: &str = "1a2b3c4d5e6f708192a3b4c5d6e7f8091a2b3c4d";
const TREE: &str = "00112233445566778899aabbccddeeff00112233";

fn pin_of(url: &str, commit: &str, tree: &str) -> GitPin {
    GitPin::new(
        Url::parse(url).unwrap(),
        commit.parse().unwrap(),
        tree.parse().unwrap(),
    )
    .unwrap()
}

fn recipe(srcinfo: Srcinfo, files: &[&str]) -> Recipe {
    Recipe::new(srcinfo, files.iter().map(|name| file(name)))
}

fn decisions(verdict: &Verdict) -> Vec<Decision> {
    verdict
        .sources
        .iter()
        .map(|verdict| verdict.decision.clone())
        .collect()
}

fn dep(text: &str) -> Depend {
    Depend::parse(text).unwrap()
}

fn kind_of(text: &str) -> ErrorKind {
    Srcinfo::parse(text.as_bytes()).expect_err(text).kind
}

const SHA256: &str = "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08";

/// A one-package recipe with these sources (each with `sums`) and needs.
fn mini(base: &str, depends: &[&str], makedepends: &[&str]) -> Srcinfo {
    let mut text = format!("pkgbase = {base}\n\tpkgver = 1.0\n\tpkgrel = 1\n\tarch = x86_64\n");
    for dep in depends {
        text.push_str(&format!("\tdepends = {dep}\n"));
    }
    for dep in makedepends {
        text.push_str(&format!("\tmakedepends = {dep}\n"));
    }
    text.push_str(&format!("\npkgname = {base}\n"));
    Srcinfo::parse(text.as_bytes()).unwrap()
}

fn with_sources(sources: &[&str], sums: &[(&str, &[&str])]) -> Srcinfo {
    let mut text = String::from("pkgbase = demo\n\tpkgver = 1.0\n\tpkgrel = 1\n\tarch = x86_64\n");
    for source in sources {
        text.push_str(&format!("\tsource = {source}\n"));
    }
    for (key, values) in sums {
        for value in *values {
            text.push_str(&format!("\t{key} = {value}\n"));
        }
    }
    text.push_str("\npkgname = demo\n");
    Srcinfo::parse(text.as_bytes()).unwrap_or_else(|why| panic!("{why}"))
}

#[test]
fn the_fixture_folder_is_what_its_provenance_lists() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/aur/srcinfo");
    let mut found: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    found.sort();
    assert_eq!(found, FIXTURES);
    let provenance = std::fs::read_to_string(dir.join("PROVENANCE.md")).unwrap();
    for name in &FIXTURES[1..] {
        assert!(provenance.contains(&format!("`{name}`")), "{name}");
    }
}

#[test]
fn yay_bin_is_a_sha256_download_per_architecture() {
    let srcinfo = fixture!("yay-bin.SRCINFO");
    assert_eq!(srcinfo.base.as_str(), "yay-bin");
    assert_eq!(srcinfo.version.to_string(), "12.4.2-1");
    assert_eq!(srcinfo.packages.len(), 1);
    assert!(srcinfo.builds_for("x86_64"));
    assert_eq!(
        srcinfo.description.as_deref(),
        Some("Yet another yogurt. Pacman wrapper and AUR helper written in go. Pre-compiled.")
    );

    let x86 = srcinfo.sources_for("x86_64");
    assert_eq!(x86.len(), 1);
    assert_eq!(
        x86[0].name.as_ref().unwrap().as_str(),
        "yay_12.4.2_x86_64.tar.gz"
    );
    assert!(matches!(x86[0].kind, SourceKind::Https(_)));
    assert_eq!(x86[0].sums.len(), 1);
    assert_eq!(x86[0].sums[0].algo(), SumAlgo::Sha256);
    let aarch64 = srcinfo.sources_for("aarch64");
    assert_eq!(aarch64.len(), 1);
    assert!(aarch64[0].raw().ends_with("yay_12.4.2_aarch64.tar.gz"));
    assert_ne!(x86[0].sums, aarch64[0].sums);
    assert!(srcinfo.sources_for("riscv64").is_empty());

    let depends = srcinfo.base_deps(DepKind::Depends, "x86_64");
    assert_eq!(depends, [&dep("pacman>6.1"), &dep("git")]);
    let optdepends = srcinfo.base_deps(DepKind::Optdepends, "x86_64");
    assert_eq!(optdepends, [&dep("sudo"), &dep("doas")]);
    assert!(srcinfo.meets(&dep("yay"), "x86_64"));

    let verdict = check_sources(&recipe(srcinfo, &["PKGBUILD", ".SRCINFO"]));
    assert_eq!(decisions(&verdict), [Decision::Allowed]);
    assert!(verdict.is_allowed());
}

#[test]
fn yay_git_needs_a_pin_and_is_built_only_fully_pinned() {
    let srcinfo = fixture!("yay-git.SRCINFO");
    let sources = srcinfo.sources_for("x86_64");
    assert_eq!(sources.len(), 1);
    assert_eq!(sources[0].name.as_ref().unwrap().as_str(), "yay");
    let SourceKind::Git {
        url,
        reference,
        signed,
    } = &sources[0].kind
    else {
        panic!("not git: {:?}", sources[0].kind);
    };
    assert_eq!(
        *url,
        Url::parse("https://github.com/Jguer/yay.git").unwrap()
    );
    assert_eq!(*reference, GitRef::Default);
    assert!(!signed);
    assert_eq!(sources[0].sums, [Checksum::Skip(SumAlgo::Sha256)]);

    let url = url.clone();
    let recipe = recipe(srcinfo, &["PKGBUILD"]);
    let verdict = check_sources(&recipe);
    assert_eq!(decisions(&verdict), [Decision::NeedsPin]);
    assert!(!verdict.is_refused());
    assert!(!verdict.is_allowed());

    let pin = pin_of("https://github.com/Jguer/yay.git", COMMIT, TREE);
    assert_eq!(
        pin_problems(&recipe, &[]),
        [PinProblem::Missing(url.clone())]
    );
    assert!(is_fully_pinned(&recipe, std::slice::from_ref(&pin)));

    let other = pin_of("https://example.org/other.git", COMMIT, TREE);
    assert_eq!(
        pin_problems(&recipe, &[pin.clone(), other.clone()]),
        [PinProblem::Unused(other.url().clone())]
    );
    assert_eq!(
        pin_problems(&recipe, &[pin.clone(), pin.clone()]),
        [PinProblem::Duplicate(url.clone())]
    );
}

#[test]
fn a_git_commit_fragment_must_agree_with_the_pin() {
    let srcinfo = with_sources(
        &[format!("git+https://example.org/tool.git#commit={COMMIT}").as_str()],
        &[("sha256sums", &["SKIP"])],
    );
    let recipe = recipe(srcinfo, &["PKGBUILD"]);
    let url = Url::parse("https://example.org/tool.git").unwrap();
    let pin = |commit: &str| pin_of("https://example.org/tool.git", commit, TREE);
    assert!(is_fully_pinned(&recipe, &[pin(COMMIT)]));
    assert_eq!(
        pin_problems(&recipe, &[pin("ffffffff5e6f708192a3b4c5d6e7f8091a2b3c4d")]),
        [PinProblem::CommitMismatch(url)]
    );
}

#[test]
fn a_refused_recipe_is_never_fully_pinned() {
    let srcinfo = with_sources(
        &[
            "git+https://example.org/tool.git",
            "http://example.org/a.tar.gz",
        ],
        &[("sha256sums", &["SKIP", SHA256])],
    );
    let recipe = recipe(srcinfo, &["PKGBUILD"]);
    let pin = pin_of("https://example.org/tool.git", COMMIT, TREE);
    assert_eq!(pin_problems(&recipe, &[pin]), [PinProblem::Refused]);
}

#[test]
fn a_pin_is_stored_as_text_and_read_back_through_the_same_rules() {
    let pin = pin_of("https://github.com/Jguer/yay.git", COMMIT, TREE);
    let json = serde_json::to_string(&pin).unwrap();
    assert_eq!(
        json,
        r#"{"url":"https://github.com/Jguer/yay.git","commit":"1a2b3c4d5e6f708192a3b4c5d6e7f8091a2b3c4d","tree":"00112233445566778899aabbccddeeff00112233"}"#
    );
    assert_eq!(serde_json::from_str::<GitPin>(&json).unwrap(), pin);
    for bad in [
        json.replace("https://github.com", "http://github.com"),
        json.replace("https://github.com", "https://127.0.0.1"),
        json.replace("1a2b3c4d5e6f", "1A2B3C4D5E6F"),
        json.replace("1a2b3c4d5e6f", "1a2b3c4d5e6"),
        json.replace("00112233", "0011223g"),
        json.replace(r#""tree""#, r#""extra":1,"tree""#),
    ] {
        assert!(serde_json::from_str::<GitPin>(&bad).is_err(), "{bad}");
    }
    for bad in [
        "",
        "abc",
        "1a2b3c4d",
        &"a".repeat(39),
        &"a".repeat(41),
        &"a".repeat(63),
        &"a".repeat(65),
        &"A".repeat(40),
    ] {
        assert!(bad.parse::<CommitId>().is_err(), "{bad}");
        assert!(bad.parse::<TreeHash>().is_err(), "{bad}");
    }
    // A SHA-256 repository: 64 hex digits, commit and tree alike.
    let sha256 = pin_of(
        "https://example.org/a.git",
        &"ab".repeat(32),
        &"cd".repeat(32),
    );
    let json = serde_json::to_string(&sha256).unwrap();
    assert_eq!(serde_json::from_str::<GitPin>(&json).unwrap(), sha256);
    let mixed = json.replace(&"cd".repeat(32), TREE);
    assert!(serde_json::from_str::<GitPin>(&mixed).is_err(), "{mixed}");
    assert_eq!(
        GitPin::new(
            Url::parse("https://example.org/a.git").unwrap(),
            "ab".repeat(32).parse().unwrap(),
            TREE.parse().unwrap()
        ),
        Err(GitPinError::MixedFormats)
    );
    assert!(matches!(
        GitPin::new(
            Url::parse("http://example.org/a.git").unwrap(),
            COMMIT.parse().unwrap(),
            TREE.parse().unwrap()
        ),
        Err(GitPinError::Url(_))
    ));
}

#[test]
fn paru_is_a_cargo_build_with_a_named_download() {
    let srcinfo = fixture!("paru.SRCINFO");
    assert_eq!(srcinfo.arch.len(), 8);
    let sources = srcinfo.sources_for("x86_64");
    assert_eq!(sources.len(), 1);
    assert_eq!(
        sources[0].name.as_ref().unwrap().as_str(),
        "paru-2.0.4.tar.gz"
    );
    let needs: Vec<(String, DepKind)> = srcinfo
        .build_needs("x86_64")
        .into_iter()
        .map(|(dep, kind)| (dep.to_string(), kind))
        .collect();
    assert_eq!(
        needs,
        [
            ("git".to_string(), DepKind::Depends),
            ("pacman".to_string(), DepKind::Depends),
            ("libalpm.so>=14".to_string(), DepKind::Depends),
            ("cargo".to_string(), DepKind::Makedepends),
        ]
    );
    let verdict = check_sources(&recipe(srcinfo, &["PKGBUILD"]));
    assert!(verdict.is_allowed());
}

#[test]
fn a_recipes_base_and_its_package_names_are_different_types() {
    let srcinfo = fixture!("split-handmade.SRCINFO");
    // Both read `fooview` for the first package, yet the base is an
    // `AurBase` and each name a `PackageName`: neither can stand for the
    // other, they only meet through `as_package_name`.
    let base: &AurBase = &srcinfo.base;
    let names: Vec<&PackageName> = srcinfo
        .packages
        .iter()
        .map(|package| &package.name)
        .collect();
    assert_eq!(base.as_str(), "fooview");
    assert_eq!(names.len(), 3);
    assert_eq!(base.as_package_name(), names[0]);
    for other in &names[1..] {
        assert_ne!(base.as_package_name(), *other);
    }
    // The plan keeps the base, not a package name, for a split recipe.
    let repo = Repo(&[
        "glibc",
        "libfoo",
        "cmake",
        "ninja",
        "nasm",
        "python-pytest",
        "intel-media-driver",
    ]);
    let plan = plan(&srcinfo, &repo, &Aur(Vec::new())).unwrap();
    let node: &AurBase = &plan.nodes()[0].base;
    assert_eq!(node, base);
}

#[test]
fn a_split_package_overrides_and_empties_the_base_arrays() {
    let srcinfo = fixture!("split-handmade.SRCINFO");
    assert_eq!(srcinfo.base.as_str(), "fooview");
    assert_eq!(srcinfo.version.to_string(), "1:3.1.0-2");
    assert_eq!(
        srcinfo.install.as_ref().unwrap().as_str(),
        "fooview.install"
    );
    let names: Vec<&str> = srcinfo
        .packages
        .iter()
        .map(|package| package.name.as_str())
        .collect();
    assert_eq!(names, ["fooview", "fooview-data", "fooview-docs"]);
    let [main, data, docs] = &srcinfo.packages[..] else {
        panic!("three packages");
    };
    assert_eq!(main.arch, None);
    assert_eq!(data.arch.as_ref().unwrap()[0].as_str(), "any");

    let deps = |package, kind| -> Vec<String> {
        srcinfo
            .package_deps(package, kind, "x86_64")
            .into_iter()
            .map(Depend::to_string)
            .collect()
    };
    // Its own plain array, and the base's x86_64 one it does not override.
    assert_eq!(
        deps(main, DepKind::Depends),
        [
            "glibc",
            "libfoo>=2.0",
            "fooview-data=1:3.1.0",
            "intel-media-driver"
        ]
    );
    assert_eq!(deps(main, DepKind::Provides), ["foo-viewer=3.1.0"]);
    // `depends = `: emptied, not inherited.
    assert_eq!(deps(data, DepKind::Depends), ["intel-media-driver"]);
    assert!(deps(docs, DepKind::Depends).contains(&"intel-media-driver".to_string()));
    assert_eq!(deps(docs, DepKind::Optdepends), ["fooview"]);
    assert_eq!(
        srcinfo
            .package_deps(data, DepKind::Depends, "aarch64")
            .len(),
        0
    );

    let needs: Vec<String> = srcinfo
        .build_needs("x86_64")
        .into_iter()
        .map(|(dep, _)| dep.to_string())
        .collect();
    assert_eq!(
        needs,
        [
            "glibc",
            "libfoo>=2.0",
            "intel-media-driver",
            "fooview-data=1:3.1.0",
            "cmake",
            "ninja",
            "nasm"
        ],
        "checkdepends are left out (--nocheck)"
    );

    let sources = srcinfo.sources_for("x86_64");
    assert_eq!(sources.len(), 3);
    assert!(sources.iter().all(|source| source.sums.len() == 2));
    assert_eq!(
        sources[1].kind,
        SourceKind::Local(source_name("0001-fix-build.patch"))
    );

    let all_files = [
        "PKGBUILD",
        "fooview.install",
        "0001-fix-build.patch",
        "fooview.desktop",
    ];
    let verdict = check_sources(&recipe(srcinfo.clone(), &all_files));
    assert!(verdict.is_allowed(), "{verdict:?}");
    let verdict = check_sources(&recipe(srcinfo, &["PKGBUILD", "fooview.desktop"]));
    assert_eq!(
        decisions(&verdict),
        [
            Decision::Allowed,
            Decision::Refused(Refusal::NotInRecipe),
            Decision::Allowed
        ]
    );
}

#[test]
fn md5_only_downloads_need_a_pin_and_the_recipe_file_is_pinned_by_the_review() {
    let srcinfo = fixture!("ttf-ms-fonts.SRCINFO");
    assert!(srcinfo.builds_for("x86_64"), "arch = any");
    let verdict = check_sources(&recipe(srcinfo, &["PKGBUILD", "LICENSE"]));
    let pin = Decision::NeedsPin;
    assert_eq!(
        decisions(&verdict),
        [pin.clone(), pin.clone(), pin, Decision::Allowed]
    );
    assert!(!verdict.is_refused());
    assert!(!verdict.is_allowed());
    assert_eq!(verdict.needing_pins().count(), 3);
    let weak = Refusal::WeakChecksum(vec![SumAlgo::Md5]);
    for source in &verdict.sources[..3] {
        assert_eq!(source.pin_reason(), Some(weak.clone()));
    }
    assert_eq!(verdict.sources[3].pin_reason(), None);
    assert_eq!(weak.code(), "unpinned_source");
}

#[test]
fn a_file_of_the_recipe_is_taken_whatever_its_sums_say() {
    let srcinfo = with_sources(
        &["fix.patch", "other.patch", "third.patch"],
        &[(
            "md5sums",
            &["SKIP", "d41d8cd98f00b204e9800998ecf8427e", "SKIP"],
        )],
    );
    let verdict = check_sources(&recipe(
        srcinfo,
        &["PKGBUILD", "fix.patch", "other.patch", "third.patch"],
    ));
    assert!(verdict.is_allowed(), "{verdict:?}");
}

#[test]
fn skip_on_a_download_needs_a_pin() {
    let verdict = check_sources(&recipe(fixture!("skip-handmade.SRCINFO"), &["PKGBUILD"]));
    assert_eq!(decisions(&verdict), [Decision::NeedsPin]);
    assert_eq!(
        verdict.sources[0].pin_reason(),
        Some(Refusal::SkippedChecksum)
    );
}

#[test]
fn http_and_the_git_protocol_are_refused_as_not_https() {
    for (srcinfo, scheme) in [
        (fixture!("http-handmade.SRCINFO"), "http"),
        (fixture!("git-protocol-handmade.SRCINFO"), "git"),
    ] {
        let verdict = check_sources(&recipe(srcinfo, &["PKGBUILD"]));
        let [one] = &verdict.sources[..] else {
            panic!("one source");
        };
        let Decision::Refused(Refusal::NotHttps(found)) = &one.decision else {
            panic!("{scheme}: {:?}", one.decision);
        };
        assert_eq!(found.as_str(), scheme);
    }
}

#[test]
fn every_source_rule_has_its_refusal() {
    let srcinfo = with_sources(
        &[
            "https://example.org/a.tar.gz",
            "https://example.org/b.tar.gz",
            "https://example.org/c.tar.gz",
            "https://example.org/d.tar.gz",
            "ftp://example.org/e.tar.gz",
            "git+ssh://example.org/f.git",
            "svn+https://example.org/g",
            "https://10.0.0.1/h.tar.gz",
            "https://exa mple.org/i.tar.gz",
            "https://example.org/download?id=1",
            "git+https://example.org/j.git#revision=2",
            "git+https://example.org/k.git#tag=v1?signed",
            "missing.patch",
            "a.tar.gz::https://example.org/other.tar.gz",
            "PKGBUILD::https://example.org/evil",
        ],
        &[
            (
                "sha256sums",
                &[
                    SHA256, "SKIP", "SKIP", "SKIP", SHA256, "SKIP", "SKIP", SHA256, SHA256, SHA256,
                    "SKIP", "SKIP", SHA256, SHA256, SHA256,
                ],
            ),
            (
                "sha1sums",
                &[
                    "SKIP",
                    "SKIP",
                    "a94a8fe5ccb19ba61c4c0873d391e987982fbbd3",
                    "SKIP",
                    "SKIP",
                    "SKIP",
                    "SKIP",
                    "SKIP",
                    "SKIP",
                    "SKIP",
                    "SKIP",
                    "SKIP",
                    "SKIP",
                    "SKIP",
                    "SKIP",
                ],
            ),
        ],
    );
    let verdict = check_sources(&recipe(srcinfo, &["PKGBUILD"]));
    let refused = |refusal| Decision::Refused(refusal);
    let found = decisions(&verdict);
    assert_eq!(found[0], Decision::Allowed);
    assert_eq!(found[1], Decision::NeedsPin);
    assert_eq!(found[2], Decision::NeedsPin);
    assert_eq!(found[3], Decision::NeedsPin);
    let reason = |at: usize| verdict.sources[at].pin_reason();
    assert_eq!(reason(0), None);
    assert_eq!(reason(1), Some(Refusal::SkippedChecksum));
    assert_eq!(reason(2), Some(Refusal::WeakChecksum(vec![SumAlgo::Sha1])));
    assert_eq!(reason(3), Some(Refusal::SkippedChecksum));
    assert_eq!(reason(10), None, "git: pinned by its commit");
    assert!(matches!(&found[4], Decision::Refused(Refusal::NotHttps(s)) if s.as_str() == "ftp"));
    assert!(
        matches!(&found[5], Decision::Refused(Refusal::NotHttps(s)) if s.as_str() == "git+ssh")
    );
    assert_eq!(found[6], refused(Refusal::UnsupportedVcs(source::Vcs::Svn)));
    assert_eq!(
        found[7],
        refused(Refusal::UnsafeHost(crate::url::UrlError::IpLiteral))
    );
    assert_eq!(
        found[8],
        refused(Refusal::MalformedUrl(crate::url::UrlError::Control))
    );
    assert_eq!(found[9], refused(Refusal::BadFileName));
    assert_eq!(found[10], refused(Refusal::BadFragment));
    assert_eq!(found[11], refused(Refusal::SignedSource));
    assert_eq!(found[12], refused(Refusal::NotInRecipe));
    assert_eq!(found[13], refused(Refusal::DuplicateFile), "a.tar.gz twice");
    assert_eq!(
        found[14],
        refused(Refusal::DuplicateFile),
        "named like PKGBUILD"
    );
}

#[test]
fn a_source_with_no_checksum_array_needs_a_pin() {
    let srcinfo = with_sources(&["https://example.org/a.tar.gz"], &[]);
    let verdict = check_sources(&recipe(srcinfo, &["PKGBUILD"]));
    assert_eq!(decisions(&verdict), [Decision::NeedsPin]);
    assert_eq!(verdict.sources[0].pin_reason(), Some(Refusal::NoChecksum));
}

#[test]
fn the_recipe_must_build_for_x86_64_and_list_no_signing_key() {
    let text = format!(
        "pkgbase = armonly\n\tpkgver = 1\n\tpkgrel = 1\n\tarch = aarch64\n\tarch = armv7h\n\
         \tvalidpgpkeys = {key}\n\tsource = https://example.org/a.tar.gz\n\tsha256sums = {SHA256}\n\
         \npkgname = armonly\n",
        key = "ABCDEF0123456789ABCDEF0123456789ABCDEF01"
    );
    let srcinfo = Srcinfo::parse(text.as_bytes()).unwrap();
    let verdict = check_sources(&recipe(srcinfo, &["PKGBUILD"]));
    assert_eq!(
        verdict.recipe,
        [
            RecipeRefusal::Architecture(vec!["aarch64".into(), "armv7h".into()]),
            RecipeRefusal::SigningKeys(vec!["ABCDEF0123456789ABCDEF0123456789ABCDEF01".into()]),
        ]
    );
    // Its sources pass, yet the recipe is refused.
    assert_eq!(decisions(&verdict), [Decision::Allowed]);
    assert!(verdict.is_refused());
}

#[test]
fn checksum_arrays_of_another_length_are_an_error() {
    let text = format!(
        "pkgbase = a\n\tpkgver = 1\n\tpkgrel = 1\n\tarch = x86_64\n\
         \tsource = https://example.org/a.tar.gz\n\tsource = https://example.org/b.tar.gz\n\
         \tsha256sums = {SHA256}\n\npkgname = a\n"
    );
    assert_eq!(
        kind_of(&text),
        ErrorKind::SumsLength {
            algo: SumAlgo::Sha256,
            arch: None,
            sources: 2,
            sums: 1
        }
    );
    let text = format!(
        "pkgbase = a\n\tpkgver = 1\n\tpkgrel = 1\n\tarch = x86_64\n\
         \tsource = https://example.org/a.tar.gz\n\tsha256sums = {SHA256}\n\
         \tsha256sums_x86_64 = {SHA256}\n\npkgname = a\n"
    );
    assert_eq!(
        kind_of(&text),
        ErrorKind::SumsLength {
            algo: SumAlgo::Sha256,
            arch: Some("x86_64".into()),
            sources: 0,
            sums: 1
        }
    );
    let text = format!(
        "pkgbase = a\n\tpkgver = 1\n\tpkgrel = 1\n\tarch = x86_64\n\
         \tsource = https://example.org/a.tar.gz\n\tsha256sums = {SHA256}\n\
         \tmd5sums = SKIP\n\tmd5sums = SKIP\n\npkgname = a\n"
    );
    assert!(matches!(
        kind_of(&text),
        ErrorKind::SumsLength {
            algo: SumAlgo::Md5,
            ..
        }
    ));
}

#[test]
fn a_huge_file_and_an_overlong_line_are_refused() {
    let huge = vec![b'#'; SRCINFO_MAX_BYTES + 1];
    assert_eq!(Srcinfo::parse(&huge).unwrap_err().kind, ErrorKind::TooLarge);
    let long = format!(
        "pkgbase = a\n\tpkgdesc = {}\n",
        "x".repeat(SRCINFO_MAX_LINE)
    );
    let error = Srcinfo::parse(long.as_bytes()).unwrap_err();
    assert_eq!((error.line, error.kind), (Some(2), ErrorKind::LineTooLong));
    // Exactly at the caps, the file still reads.
    let mut at_cap = String::from("pkgbase = a\n\tpkgver = 1\n\tpkgrel = 1\n\tarch = x86_64\n");
    let desc = format!(
        "\tpkgdesc = {}",
        "x".repeat(SRCINFO_MAX_LINE - "\tpkgdesc = ".len())
    );
    at_cap.push_str(&desc);
    at_cap.push_str("\n\npkgname = a\n");
    assert!(Srcinfo::parse(at_cap.as_bytes()).is_ok());
}

#[test]
fn every_bound_and_shape_rule_refuses_with_its_line() {
    let head = "pkgbase = a\n\tpkgver = 1\n\tpkgrel = 1\n\tarch = x86_64\n";
    let tail = "\npkgname = a\n";
    let wrap = |middle: &str| format!("{head}{middle}{tail}");
    let many_depends: String = (0..=SRCINFO_MAX_VALUES)
        .map(|n| format!("\tdepends = dep{n}\n"))
        .collect();
    let many_packages: String = format!(
        "{head}{}",
        (0..=SRCINFO_MAX_PACKAGES)
            .map(|n| format!("\npkgname = p{n}\n"))
            .collect::<String>()
    );
    for (text, kind, line) in [
        (wrap("\tpkgdesc = a\rb\n"), ErrorKind::ControlChar, Some(5)),
        (wrap("\tpkgdesc = a\u{1b}[31m\n"), ErrorKind::ControlChar, Some(5)),
        (wrap("\tpkgdesc = a\u{85}\n"), ErrorKind::ControlChar, Some(5)),
        (wrap("\tpkgdesc = a\tb\n"), ErrorKind::ControlChar, Some(5)),
        (wrap("\tevilkey = x\n"), ErrorKind::UnknownKey, Some(5)),
        (wrap("\tdepends=x\n"), ErrorKind::Syntax, Some(5)),
        (wrap("\tjust words\n"), ErrorKind::Syntax, Some(5)),
        (wrap("\tDepends = x\n"), ErrorKind::Syntax, Some(5)),
        (wrap("\tpkgver = 2\n"), ErrorKind::SingleTwice, Some(5)),
        (wrap(&many_depends), ErrorKind::TooManyValues, Some(5 + SRCINFO_MAX_VALUES)),
        (many_packages, ErrorKind::TooManyPackages, Some(5 + 2 * SRCINFO_MAX_PACKAGES + 1)),
        (wrap("\tlicense_x86_64 = MIT\n"), ErrorKind::NotAllowedHere, Some(5)),
        (wrap("\tdepends_aarch64 = x\n"), ErrorKind::ArchNotListed, Some(5)),
        (wrap("\tdepends_any = x\n"), ErrorKind::ArchNotListed, Some(5)),
        (wrap("\tdepends_x86-64 = x\n"), ErrorKind::Syntax, Some(5)),
        (wrap("\tsource_ = x\n"), ErrorKind::UnknownKey, Some(5)),
        (wrap("\tdepends = foo>=\n"), ErrorKind::BadDepend, Some(5)),
        (wrap("\tdepends = -rf\n"), ErrorKind::BadDepend, Some(5)),
        (wrap("\tvalidpgpkeys = 0123ABCD\n"), ErrorKind::BadValue("validpgpkeys"), Some(5)),
        (wrap("\tinstall = ../x.install\n"), ErrorKind::BadValue("install"), Some(5)),
        (
            wrap(&format!("\tsource = https://example.org/a\n\tsha256sums = {}\n", SHA256.to_uppercase())),
            ErrorKind::BadSum(SumAlgo::Sha256),
            Some(6),
        ),
        (
            format!("{head}\npkgname = a\n\tsource = https://example.org/a\n"),
            ErrorKind::NotAllowedHere,
            Some(7),
        ),
        (
            format!("{head}\npkgname = a\n\tmakedepends = cmake\n"),
            ErrorKind::NotAllowedHere,
            Some(7),
        ),
        (format!("{head}\npkgname = a\n\npkgname = a\n"), ErrorKind::PackageTwice, Some(8)),
        (format!("{head}pkgbase = b\n{tail}"), ErrorKind::PkgbaseTwice, Some(5)),
        ("\tpkgver = 1\n".to_string(), ErrorKind::OutsideSection, Some(1)),
        ("pkgname = a\n".to_string(), ErrorKind::OutsideSection, Some(1)),
        (String::new(), ErrorKind::NoPkgbase, None),
        (head.to_string(), ErrorKind::NoPackage, None),
        (
            "pkgbase = -a\n\tpkgver = 1\n\tpkgrel = 1\n\tarch = x86_64\n\npkgname = a\n".to_string(),
            ErrorKind::BadName(crate::ident::IdentError::BadStart('-')),
            Some(1),
        ),
        (
            "pkgbase = a\n\tpkgver = 1\n\tpkgrel = 1\n\tarch = x86_64\n\npkgname = a/b\n".to_string(),
            ErrorKind::BadName(crate::ident::IdentError::BadChar('/')),
            Some(6),
        ),
        ("pkgbase = a\n\tpkgver = 1-2\n\tpkgrel = 1\n\tarch = x86_64\n\npkgname = a\n".to_string(), ErrorKind::BadVersion, Some(2)),
        ("pkgbase = a\n\tpkgver = 1:2\n\tpkgrel = 1\n\tarch = x86_64\n\npkgname = a\n".to_string(), ErrorKind::BadVersion, Some(2)),
        ("pkgbase = a\n\tpkgver = 1\n\tpkgrel = 1.a\n\tarch = x86_64\n\npkgname = a\n".to_string(), ErrorKind::BadVersion, Some(3)),
        ("pkgbase = a\n\tpkgver = 1\n\tpkgrel = 1\n\tepoch = -1\n\tarch = x86_64\n\npkgname = a\n".to_string(), ErrorKind::BadVersion, Some(4)),
        ("pkgbase = a\n\tpkgrel = 1\n\tarch = x86_64\n\npkgname = a\n".to_string(), ErrorKind::Missing("pkgver"), None),
        ("pkgbase = a\n\tpkgver = 1\n\tarch = x86_64\n\npkgname = a\n".to_string(), ErrorKind::Missing("pkgrel"), None),
        ("pkgbase = a\n\tpkgver = 1\n\tpkgrel = 1\n\npkgname = a\n".to_string(), ErrorKind::Missing("arch"), None),
        ("pkgbase = a\n\tpkgver = 1\n\tpkgrel = 1\n\tarch = x86/64\n\npkgname = a\n".to_string(), ErrorKind::BadArch, Some(4)),
    ] {
        let error = Srcinfo::parse(text.as_bytes()).expect_err(&text);
        assert_eq!((error.kind, error.line), (kind, line), "{text:?}");
    }
    let error = Srcinfo::parse(b"pkgbase = a\n\tpkgdesc = \xff\n").unwrap_err();
    assert_eq!(error.kind, ErrorKind::NotUtf8);
}

#[test]
fn an_error_never_carries_the_file_text() {
    let text = "pkgbase = a\n\tevil_secret = token\n\npkgname = a\n";
    let error = Srcinfo::parse(text.as_bytes()).unwrap_err();
    let shown = error.to_string();
    assert!(
        !shown.contains("evil") && !shown.contains("token"),
        "{shown}"
    );
    assert_eq!(shown, "line 2: an unknown key");
}

#[test]
fn comments_blank_lines_and_spaces_are_taken_as_makepkg_writes_them() {
    let text =
        "# Generated by makepkg\n\npkgbase = a\n  pkgver = 1\n\tpkgrel = 1\n\tarch = x86_64\n\
                \tpkgdesc = trailing   \n\n\n# between\npkgname = a\n";
    let srcinfo = Srcinfo::parse(text.as_bytes()).unwrap();
    assert_eq!(srcinfo.description.as_deref(), Some("trailing"));
}

/// The repositories of the tests: a fixed list of names.
struct Repo(&'static [&'static str]);

impl RepoDeps for Repo {
    fn satisfies(&self, dep: &Depend) -> bool {
        self.0.contains(&dep.name.as_str())
    }
}

/// The AUR of the tests: these recipes, found by what they meet, or, for
/// `Lying`, always the first one.
struct Aur(Vec<Srcinfo>);

impl AurRecipes for Aur {
    fn find(&self, dep: &Depend) -> Option<&Srcinfo> {
        self.0.iter().find(|recipe| recipe.meets(dep, BUILD_ARCH))
    }
}

struct Lying(Srcinfo);

impl AurRecipes for Lying {
    fn find(&self, _: &Depend) -> Option<&Srcinfo> {
        Some(&self.0)
    }
}

fn bases(chain: &[AurBase]) -> Vec<&str> {
    chain.iter().map(|name| name.as_str()).collect()
}

#[test]
fn a_plan_of_depth_two_is_built_deepest_first() {
    let root = mini("app", &["glibc", "libmid"], &["cmake"]);
    let aur = Aur(vec![
        mini("libmid", &["libleaf>=1.0"], &[]),
        mini("libleaf", &["glibc"], &[]),
    ]);
    let plan = plan(&root, &Repo(&["glibc", "cmake"]), &aur).unwrap();
    let nodes: Vec<(&str, usize)> = plan
        .nodes()
        .iter()
        .map(|node| (node.base.as_str(), node.depth))
        .collect();
    assert_eq!(nodes, [("app", 0), ("libmid", 1), ("libleaf", 2)]);
    assert_eq!(plan.nodes()[0].aur_deps, [1]);
    assert_eq!(plan.nodes()[0].repo_deps, [dep("glibc"), dep("cmake")]);
    assert_eq!(plan.build_order(), [2, 1, 0]);
    assert_eq!(MAX_AUR_DEPTH, 2);
}

#[test]
fn a_third_level_is_refused_with_its_chain() {
    let root = mini("app", &["b"], &[]);
    let aur = Aur(vec![
        mini("b", &["c"], &[]),
        mini("c", &[], &["d"]),
        mini("d", &[], &[]),
    ]);
    let error = plan(&root, &Repo(&[]), &aur).unwrap_err();
    let PlanError::TooDeep { chain } = &error else {
        panic!("{error:?}");
    };
    assert_eq!(bases(chain), ["app", "b", "c", "d"]);
    assert_eq!(
        error.technical(),
        "AUR chain deeper than 2: app → b → c → d"
    );
}

#[test]
fn an_edge_between_known_nodes_cannot_make_a_chain_longer() {
    // app → b → d and app → c → e are depth 2; d → e makes app → b → d → e.
    let root = mini("app", &["b", "c"], &[]);
    let aur = Aur(vec![
        mini("b", &["d"], &[]),
        mini("c", &["e"], &[]),
        mini("d", &["e"], &[]),
        mini("e", &[], &[]),
    ]);
    let error = plan(&root, &Repo(&[]), &aur).unwrap_err();
    assert_eq!(
        error,
        PlanError::TooDeep {
            chain: ["app", "b", "d", "e"]
                .iter()
                .map(|name| name.parse().unwrap())
                .collect()
        }
    );
}

#[test]
fn a_cycle_is_refused_with_its_chain() {
    let root = mini("app", &[], &["b"]);
    let aur = Aur(vec![mini("b", &["app"], &[])]);
    let error = plan(&root, &Repo(&[]), &aur).unwrap_err();
    let PlanError::Cycle { chain } = &error else {
        panic!("{error:?}");
    };
    assert_eq!(bases(chain), ["app", "b", "app"]);

    let own = mini("selfish", &[], &["selfish"]);
    let PlanError::Cycle { chain } = plan(&own, &Repo(&[]), &Aur(vec![])).unwrap_err() else {
        panic!("not a cycle");
    };
    assert_eq!(bases(&chain), ["selfish", "selfish"]);
}

#[test]
fn a_split_recipe_needing_its_own_package_at_run_time_is_no_edge() {
    let srcinfo = fixture!("split-handmade.SRCINFO");
    let repo = Repo(&[
        "glibc",
        "libfoo",
        "intel-media-driver",
        "cmake",
        "ninja",
        "nasm",
    ]);
    let plan = plan(&srcinfo, &repo, &Aur(vec![])).unwrap();
    assert_eq!(plan.nodes().len(), 1);
    assert!(plan.nodes()[0].aur_deps.is_empty());
    assert_eq!(plan.nodes()[0].repo_deps.len(), 6);
}

#[test]
fn a_need_nobody_meets_is_named_with_who_needs_it() {
    let root = mini("app", &["b"], &[]);
    let aur = Aur(vec![mini("b", &["ghost>=2"], &[])]);
    let error = plan(&root, &Repo(&[]), &aur).unwrap_err();
    let PlanError::Unresolved {
        dep: missing,
        chain,
    } = &error
    else {
        panic!("{error:?}");
    };
    assert_eq!(missing.to_string(), "ghost>=2");
    assert_eq!(bases(chain), ["app", "b"]);
    // An index that answers with a recipe that does not meet the need.
    let error = plan(&root, &Repo(&[]), &Lying(mini("other", &[], &[]))).unwrap_err();
    assert!(matches!(error, PlanError::Unresolved { .. }), "{error:?}");
    // A version the AUR recipe does not have.
    let root = mini("app", &["b>=9"], &[]);
    let error = plan(&root, &Repo(&[]), &Aur(vec![mini("b", &[], &[])])).unwrap_err();
    assert!(matches!(error, PlanError::Unresolved { .. }), "{error:?}");
}

#[test]
fn more_than_eight_recipes_are_refused() {
    let names = ["n1", "n2", "n3", "n4", "n5", "n6", "n7", "n8"];
    let root = mini("app", &names, &[]);
    let aur = Aur(names.iter().map(|name| mini(name, &[], &[])).collect());
    assert_eq!(names.len(), MAX_PLAN_NODES);
    assert_eq!(
        plan(&root, &Repo(&[]), &aur).unwrap_err(),
        PlanError::TooManyNodes
    );
    let root = mini("app", &names[..7], &[]);
    assert_eq!(
        plan(&root, &Repo(&[]), &aur).unwrap().nodes().len(),
        MAX_PLAN_NODES
    );
}

/// The `{{name}}`s of one catalog string.
fn placeholders(value: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut rest = value;
    while let Some(start) = rest.find("{{") {
        let after = &rest[start + 2..];
        let end = after.find("}}").unwrap();
        names.push(after[..end].trim().to_string());
        rest = &after[end + 2..];
    }
    names.sort();
    names.dedup();
    names
}

fn catalog_value(catalog: &serde_json::Value, key: Key) -> &str {
    key.path()
        .split('.')
        .fold(catalog, |value, segment| &value[segment])
        .as_str()
        .unwrap_or_else(|| panic!("{} is missing", key.path()))
}

/// Every reason's Basic and Advanced keys are the code's, both catalogs hold
/// them, and each detail takes exactly the placeholders the code fills.
#[test]
fn every_reason_has_its_strings_and_placeholders() {
    let catalogs: Vec<serde_json::Value> = [
        include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/locales/en.json")),
        include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/locales/fr.json")),
    ]
    .iter()
    .map(|text| serde_json::from_str(text).unwrap())
    .collect();
    let source = Source::parse("https://example.org/a.tar.gz");
    type Case = (Key, Key, Vec<(&'static str, String)>);
    let mut cases: Vec<Case> = Vec::new();
    for refusal in every_refusal() {
        cases.push((
            refusal.basic_key(),
            refusal.detail_key(),
            refusal.detail_args(&source),
        ));
        assert!(!refusal.technical().is_empty());
    }
    for refusal in every_recipe_refusal() {
        cases.push((
            refusal.basic_key(),
            refusal.detail_key(),
            refusal.detail_args(),
        ));
        assert!(!refusal.technical().is_empty());
    }
    let names =
        |list: &[&str]| -> Vec<AurBase> { list.iter().map(|name| name.parse().unwrap()).collect() };
    for error in [
        PlanError::TooDeep {
            chain: names(&["a", "b", "c", "d"]),
        },
        PlanError::Cycle {
            chain: names(&["a", "b", "a"]),
        },
        PlanError::TooManyNodes,
        PlanError::TooManyRepoNeeds,
        PlanError::Unresolved {
            dep: dep("x>=1"),
            chain: names(&["a"]),
        },
    ] {
        cases.push((error.basic_key(), error.detail_key(), error.detail_args()));
        assert!(!error.technical().is_empty());
    }
    let mut seen = Vec::new();
    for (basic, detail, args) in cases {
        assert!(keys::ALL.contains(&basic) && keys::ALL.contains(&detail));
        assert!(basic.path().ends_with(".basic") && detail.path().ends_with(".detail"));
        seen.push(detail.path());
        let mut filled: Vec<String> = args.iter().map(|(name, _)| name.to_string()).collect();
        filled.sort();
        for catalog in &catalogs {
            assert!(placeholders(catalog_value(catalog, basic)).is_empty());
            assert_eq!(
                placeholders(catalog_value(catalog, detail)),
                filled,
                "{}",
                detail.path()
            );
        }
    }
    // Every recipe key of the catalogs belongs to a reason.
    let recipe_keys: Vec<&str> = keys::ALL
        .iter()
        .map(|key| key.path())
        .filter(|path| path.starts_with("store.recipe.") && path.ends_with(".detail"))
        .collect();
    seen.sort_unstable();
    seen.dedup();
    let mut expected = recipe_keys.clone();
    expected.sort_unstable();
    assert_eq!(seen, expected);
}

#[test]
fn every_refused_scheme_and_unsafe_name_is_an_unsupported_source() {
    let refused = [
        "git://example.org/a.git",
        "http://example.org/a.tar.gz",
        "ssh://git@example.org/a.git",
        "file:///etc/passwd",
        "ftp://example.org/a.tar.gz",
        "rsync://example.org/a",
        "scp://example.org/a",
        "git+http://example.org/a.git",
        "git+ssh://git@example.org/a.git",
        "git+file:///srv/a.git",
        "git+git://example.org/a.git",
        "git@example.org:a.git",
        "ext::sh -c id",
        "../x",
        "/etc/x",
        "-rf",
        ".hidden",
        "a\u{2215}b",
        "a\u{ff0f}b",
        "../x::https://example.org/a.tar.gz",
        "/etc/x::https://example.org/a.tar.gz",
        "-rf::https://example.org/a.tar.gz",
        ".hidden::https://example.org/a.tar.gz",
        "https://example.org/.hidden",
        "HTTPS://example.org/a.tar.gz",
    ];
    let sums = vec![SHA256; refused.len()];
    let srcinfo = with_sources(&refused, &[("sha256sums", sums.as_slice())]);
    // `.hidden` is a file of the recipe, and still no source name.
    let verdict = check_sources(&recipe(srcinfo, &["PKGBUILD", ".hidden"]));
    assert_eq!(verdict.sources.len(), refused.len());
    for (raw, verdict) in refused.iter().zip(&verdict.sources) {
        let Decision::Refused(refusal) = &verdict.decision else {
            panic!("{raw:?}: {:?}", verdict.decision);
        };
        assert_eq!(refusal.code(), "unsupported_source", "{raw:?}: {refusal:?}");
        assert_eq!(verdict.source.name, None, "{raw:?}");
    }
}

#[test]
fn a_sum_of_the_wrong_length_is_refused_with_its_line() {
    let head = "pkgbase = a\n\tpkgver = 1\n\tpkgrel = 1\n\tarch = x86_64\n\tsource = https://example.org/a\n";
    for algo in SumAlgo::ALL.into_iter().filter(|algo| *algo != SumAlgo::Ck) {
        let len = match algo {
            SumAlgo::Md5 => 32,
            SumAlgo::Sha1 => 40,
            SumAlgo::Sha224 => 56,
            SumAlgo::Sha256 => 64,
            SumAlgo::Sha384 => 96,
            _ => 128,
        };
        for bad in [
            "a".repeat(len - 1),
            "a".repeat(len + 1),
            "a".repeat(len - 2),
            "a".repeat(if len == 64 { 128 } else { 64 }),
        ] {
            let text = format!("{head}\t{} = {bad}\n\npkgname = a\n", algo.key());
            let error = Srcinfo::parse(text.as_bytes()).expect_err(&text);
            assert_eq!(
                (error.kind, error.line),
                (ErrorKind::BadSum(algo), Some(6)),
                "{algo:?} {}",
                bad.len()
            );
        }
        let good = format!(
            "{head}\t{} = {}\n\npkgname = a\n",
            algo.key(),
            "a".repeat(len)
        );
        assert!(Srcinfo::parse(good.as_bytes()).is_ok(), "{algo:?}");
    }
    let text = format!("{head}\tcksums = 4294967296\n\npkgname = a\n");
    assert_eq!(kind_of(&text), ErrorKind::BadSum(SumAlgo::Ck));
}

#[test]
fn too_many_remote_or_git_sources_refuse_the_recipe() {
    let downloads = |count: usize| -> Vec<String> {
        (0..count)
            .map(|n| format!("https://example.org/f{n}.tar.gz"))
            .collect()
    };
    let refusals = |sources: &[String]| {
        let sources: Vec<&str> = sources.iter().map(String::as_str).collect();
        let sums = vec![SHA256; sources.len()];
        check_sources(&recipe(
            with_sources(&sources, &[("sha256sums", sums.as_slice())]),
            &["PKGBUILD"],
        ))
        .recipe
    };
    assert!(refusals(&downloads(MAX_REMOTE_SOURCES)).is_empty());
    assert_eq!(
        refusals(&downloads(MAX_REMOTE_SOURCES + 1)),
        [RecipeRefusal::TooManySources(MAX_REMOTE_SOURCES + 1)]
    );
    let git = |count: usize| -> Vec<String> {
        (0..count)
            .map(|n| format!("git+https://example.org/r{n}.git"))
            .collect()
    };
    assert!(refusals(&git(MAX_GIT_SOURCES)).is_empty());
    let refused = refusals(&git(MAX_GIT_SOURCES + 1));
    assert_eq!(refused, [RecipeRefusal::TooManyGit(MAX_GIT_SOURCES + 1)]);
    assert_eq!(refused[0].code(), "too_many_sources");
}

#[test]
fn the_evaluation_must_declare_exactly_the_reviewed_sources() {
    let reviewed = fixture!("split-handmade.SRCINFO");
    let text = String::from_utf8(
        include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/aur/srcinfo/split-handmade.SRCINFO"
        ))
        .to_vec(),
    )
    .unwrap();
    let evaluate = |text: &str| Srcinfo::parse(text.as_bytes()).unwrap();
    assert_eq!(check_evaluation(&reviewed, &evaluate(&text)), Ok(()));
    // Needs and package names may differ: the evaluation's are used.
    let more_needs = text.replacen(
        "\tmakedepends = cmake\n",
        "\tmakedepends = cmake\n\tmakedepends = meson\n",
        1,
    );
    assert_ne!(more_needs, text);
    assert_eq!(check_evaluation(&reviewed, &evaluate(&more_needs)), Ok(()));

    let sources: Vec<String> = reviewed
        .sources_for(BUILD_ARCH)
        .iter()
        .map(|source| source.raw().to_string())
        .collect();
    let first_sum = reviewed.sources_for(BUILD_ARCH)[0].sums[0].to_string();
    let first_hex = first_sum.split_once('=').unwrap().1.to_string();
    let flipped = if first_hex.starts_with('0') { "1" } else { "0" };
    let changes = [
        // Another sum.
        text.replacen(&first_hex, &format!("{flipped}{}", &first_hex[1..]), 1),
        // Another file name or URL.
        text.replacen(&sources[0], &format!("renamed.tar.gz::{}", sources[0]), 1),
        // A signing key.
        text.replacen(
            "\tarch = x86_64\n",
            &format!("\tarch = x86_64\n\tvalidpgpkeys = {}\n", "A".repeat(40)),
            1,
        ),
    ];
    for (index, changed) in changes.iter().enumerate() {
        assert_ne!(changed, &text, "change {index}");
        let evaluated = Srcinfo::parse(changed.as_bytes()).unwrap();
        let refusal =
            check_evaluation(&reviewed, &evaluated).expect_err(&format!("change {index}"));
        assert_eq!(refusal.code(), "sources_mismatch");
        let RecipeRefusal::SourcesMismatch {
            reviewed: before,
            evaluated: after,
        } = &refusal
        else {
            panic!("{refusal:?}");
        };
        assert_ne!(before, after);
        assert!(before[0].starts_with(&sources[0]));
    }
    // Order counts.
    let swapped = with_sources(
        &[
            "https://example.org/b.tar.gz",
            "https://example.org/a.tar.gz",
        ],
        &[("sha256sums", &[SHA256, SHA256])],
    );
    let ordered = with_sources(
        &[
            "https://example.org/a.tar.gz",
            "https://example.org/b.tar.gz",
        ],
        &[("sha256sums", &[SHA256, SHA256])],
    );
    assert!(check_evaluation(&ordered, &swapped).is_err());
    // Another architecture's sources do not count.
    let other_arch = |extra: &str| {
        let text = format!(
            "pkgbase = demo\n\tpkgver = 1.0\n\tpkgrel = 1\n\tarch = x86_64\n\tarch = aarch64\n\
             \tsource = https://example.org/a.tar.gz\n\tsha256sums = {SHA256}\n{extra}\npkgname = demo\n"
        );
        Srcinfo::parse(text.as_bytes()).unwrap()
    };
    let arm = format!(
        "\tsource_aarch64 = https://example.org/arm.tar.gz\n\tsha256sums_aarch64 = {SHA256}\n"
    );
    assert_eq!(check_evaluation(&other_arch(""), &other_arch(&arm)), Ok(()));
    let x86 = arm.replace("aarch64", "x86_64");
    assert!(check_evaluation(&other_arch(""), &other_arch(&x86)).is_err());
}

#[test]
fn fetch_checks_name_the_sum_or_the_pin_each_source_is_held_to() {
    let b2 = "ab".repeat(64);
    let srcinfo = with_sources(
        &[
            "https://example.org/a.tar.gz",
            "fix.patch",
            "git+https://example.org/tool.git#tag=v1.2",
        ],
        &[
            ("sha256sums", &[SHA256, "SKIP", "SKIP"]),
            (
                "md5sums",
                &["d41d8cd98f00b204e9800998ecf8427e", "SKIP", "SKIP"],
            ),
            ("b2sums", &[b2.as_str(), "SKIP", "SKIP"]),
        ],
    );
    let recipe = recipe(srcinfo, &["PKGBUILD", "fix.patch"]);
    let url = Url::parse("https://example.org/tool.git").unwrap();
    assert_eq!(
        fetch_checks(&recipe, &[]),
        Err(vec![PinProblem::Missing(url.clone())])
    );
    let pin = pin_of("https://example.org/tool.git", COMMIT, TREE);
    let checks = fetch_checks(&recipe, &[pin]).unwrap();
    let [download, local, git] = &checks[..] else {
        panic!("{checks:?}");
    };
    let FetchCheck::Download {
        url: from,
        file,
        sums,
    } = download
    else {
        panic!("{download:?}");
    };
    assert_eq!(from, &Url::parse("https://example.org/a.tar.gz").unwrap());
    assert_eq!(file, &source_name("a.tar.gz"));
    // Only the sums that pin content, never md5.
    let algos: Vec<SumAlgo> = sums.iter().map(|sum| SumAlgo::from(sum.algo())).collect();
    assert_eq!(algos, [SumAlgo::Sha256, SumAlgo::B2]);
    assert_eq!(
        local,
        &FetchCheck::RecipeFile {
            file: source_name("fix.patch")
        }
    );
    let FetchCheck::Git {
        url: remote,
        folder,
        reference,
        commit,
        tree,
    } = git
    else {
        panic!("{git:?}");
    };
    assert_eq!((remote, folder), (&url, &source_name("tool")));
    assert!(matches!(reference, GitRef::Tag(tag) if tag.as_str() == "v1.2"));
    assert_eq!(commit.to_string(), COMMIT);
    assert_eq!(tree.to_string(), TREE);

    // A refused recipe has no checks at all.
    let refused = with_sources(
        &[
            "https://example.org/a.tar.gz",
            "http://example.org/b.tar.gz",
        ],
        &[("sha256sums", &[SHA256, SHA256])],
    );
    assert_eq!(
        fetch_checks(&self::recipe(refused, &["PKGBUILD"]), &[]),
        Err(vec![PinProblem::Refused])
    );
}

#[test]
fn every_refusal_code_is_in_the_closed_set() {
    let codes = [
        "unsupported_source",
        "unpinned_source",
        "git_fragment",
        "signed_source",
        "not_in_recipe",
        "duplicate_file",
        "architecture",
        "too_many_sources",
        "sources_mismatch",
    ];
    for refusal in every_refusal() {
        assert!(codes.contains(&refusal.code()), "{refusal:?}");
    }
    for refusal in every_recipe_refusal() {
        assert!(codes.contains(&refusal.code()), "{refusal:?}");
    }
}

/// The helper's refusals name the recipe rules by these same words.
#[test]
fn every_refusal_code_is_a_word_of_the_aur_protocol() {
    use crate::helper::aur::protocol::AurReason;
    let refusals = every_refusal();
    let recipe_refusals = every_recipe_refusal();
    let codes = refusals
        .iter()
        .map(|refusal| refusal.code())
        .chain(recipe_refusals.iter().map(|refusal| refusal.code()));
    for code in codes {
        let reason: AurReason = serde_json::from_value(serde_json::json!(code))
            .unwrap_or_else(|_| panic!("{code} is not a reason of aur.1"));
        assert_eq!(serde_json::to_value(reason).unwrap(), code);
    }
}

#[test]
fn fetchers_are_the_build_needs_named_like_a_toolchain_each_once_in_order() {
    let srcinfo = mini(
        "demo",
        &["nodejs>=20", "glibc"],
        &["cargo", "go", "cargo-edit", "npm"],
    );
    assert_eq!(
        fetchers(&srcinfo, BUILD_ARCH),
        [Fetcher::Cargo, Fetcher::Go, Fetcher::Nodejs, Fetcher::Npm]
    );
    assert!(fetchers(&mini("plain", &["glibc"], &["make"]), BUILD_ARCH).is_empty());
    assert_eq!(
        fetchers(&fixture!("paru.SRCINFO"), BUILD_ARCH),
        [Fetcher::Cargo]
    );
    for fetcher in Fetcher::ALL {
        let name = fetchers::package_name(fetcher);
        assert_eq!(fetchers(&mini("one", &[], &[name]), BUILD_ARCH), [fetcher]);
    }
}
