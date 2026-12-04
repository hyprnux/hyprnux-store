//! The AUR build's pacman argvs, frozen, and the one `--root` they add.

use std::ffi::OsString;

use super::super::guard::{read_argv, refuse_moved_root};
use super::super::tests::{one_per_stage, with_options};
use super::super::{PackageRemove, RemoveMode};
use super::*;
// Through the module's own exports, as the build's steps name them.
use crate::backend::pacman::argv::{
    check_argv, check_argv_for, BaseSync, DepsResolve, GuardError, HelperBaseDb, BASE_DB,
    BASE_PACKAGES, BASE_TREE, DEPS_OPERANDS_MAX,
};
use crate::test_support::fixture_copy;

const ID: &str = "00112233445566778899aabbccddeeff";
const OTHER: &str = "ffeeddccbbaa99887766554433221100";

fn id() -> TransactionId {
    ID.parse().unwrap()
}

fn names(texts: &[&str]) -> Vec<PackageName> {
    texts.iter().map(|text| text.parse().unwrap()).collect()
}

fn strings(argv: &Argv) -> Vec<String> {
    argv.as_slice()
        .iter()
        .map(|part| part.to_str().unwrap().to_string())
        .collect()
}

fn os(parts: &[String]) -> Vec<OsString> {
    parts.iter().map(OsString::from).collect()
}

const BASE_OPERANDS: [&str; 4] = [
    "--",
    "core/base-devel",
    "core/archlinux-keyring",
    "extra/git",
];

#[test]
fn the_base_holds_the_three_packages_from_arch() {
    let operands: Vec<String> = BASE_PACKAGES
        .iter()
        .map(|package| package.repo_pkg().to_string())
        .collect();
    assert_eq!(
        operands,
        ["core/base-devel", "core/archlinux-keyring", "extra/git"]
    );
}

#[test]
fn the_base_stages_are_frozen() {
    let cache = format!("/run/hyprnux-store/{ID}/cache");
    let head = [
        "/usr/bin/pacman",
        "--root",
        "/var/lib/hyprnux-store/aurbuild/base",
        "--dbpath",
        "/var/lib/hyprnux-store/aurbuild/base/var/lib/pacman",
        "--cachedir",
        cache.as_str(),
    ];
    let with = |middle: &[&str]| -> Vec<String> {
        head.iter()
            .chain(middle)
            .chain(&BASE_OPERANDS)
            .map(|part| part.to_string())
            .collect()
    };
    assert_eq!(
        strings(&BaseSync::plan_step(&id())),
        with(&[
            "--logfile",
            "/dev/null",
            "-Sup",
            "--needed",
            "--print-format",
            "%r/%n %v",
        ])
    );
    assert_eq!(
        strings(&BaseSync::download_step(&id())),
        with(&["-Suw", "--needed", "--noconfirm", "--ask", "64"])
    );
    assert_eq!(
        strings(&BaseSync::commit_step(&id())),
        with(&["--noprogressbar", "-Su", "--needed"])
    );
    assert!(Stage::BaseCommit.changes_system());
    assert!(!Stage::BasePlan.changes_system());
    assert!(!Stage::BaseDownload.changes_system());
}

#[test]
fn the_dependency_stages_are_frozen() {
    let run = format!("/run/hyprnux-store/{ID}");
    let basedb = format!("{run}/basedb");
    let cache = format!("{run}/cache");
    let ab = names(&["zlib", "libc++"]);
    assert_eq!(
        strings(&DepsResolve::plan_step(&id(), &ab).unwrap()),
        [
            "/usr/bin/pacman",
            "--dbpath",
            &basedb,
            "--cachedir",
            &cache,
            "--logfile",
            "/dev/null",
            "-Sp",
            "--needed",
            "--print-format",
            "%r/%n %v %s",
            "--",
            "zlib",
            "libc++",
        ]
    );
    assert_eq!(
        strings(&DepsResolve::download_step(&id(), &ab).unwrap()),
        [
            "/usr/bin/pacman",
            "--dbpath",
            &basedb,
            "--cachedir",
            &cache,
            "-Sw",
            "--needed",
            "--noconfirm",
            "--ask",
            "64",
            "--",
            "zlib",
            "libc++",
        ]
    );
    assert_eq!(HelperBaseDb::new(&id()).as_os_str(), basedb.as_str());
    assert!(!Stage::DepsPlan.changes_system());
    assert!(!Stage::DepsDownload.changes_system());
}

#[test]
fn the_dependency_stages_take_one_to_256_names() {
    let many: Vec<PackageName> = (0..=DEPS_OPERANDS_MAX)
        .map(|n| format!("p{n}").parse().unwrap())
        .collect();
    for count in [1, 2, DEPS_OPERANDS_MAX] {
        let names = &many[..count];
        assert!(DepsResolve::plan_step(&id(), names).is_some(), "{count}");
        assert!(
            DepsResolve::download_step(&id(), names).is_some(),
            "{count}"
        );
    }
    for count in [0, DEPS_OPERANDS_MAX + 1] {
        let names = &many[..count];
        assert_eq!(DepsResolve::plan_step(&id(), names), None, "{count}");
        assert_eq!(DepsResolve::download_step(&id(), names), None, "{count}");
    }
    // The guard holds the same bound, and names only.
    let argv = DepsResolve::plan_step(&id(), &many[..DEPS_OPERANDS_MAX]).unwrap();
    let mut parts = argv.as_slice().to_vec();
    parts.push(OsString::from("one-more"));
    assert_eq!(
        check_argv_for(Stage::DepsPlan, &parts, &id()),
        Err(GuardError::OperandCount(
            Stage::DepsPlan,
            DEPS_OPERANDS_MAX + 1
        ))
    );
    for stage in [Stage::DepsPlan, Stage::DepsDownload] {
        let argv = if stage == Stage::DepsPlan {
            DepsResolve::plan_step(&id(), &names(&["a"])).unwrap()
        } else {
            DepsResolve::download_step(&id(), &names(&["a"])).unwrap()
        };
        let at = argv.as_slice().len() - 1;
        for bad in [
            "extra/a",
            "/var/cache/pacman/pkg/a.pkg.tar.zst",
            "-",
            "https://x",
        ] {
            let mut parts = argv.as_slice().to_vec();
            parts[at] = OsString::from(bad);
            assert_eq!(
                check_argv_for(stage, &parts, &id()),
                Err(GuardError::BadOperand(bad.into())),
                "{stage:?} {bad}"
            );
        }
        let mut none = argv.as_slice().to_vec();
        none.truncate(at - 1);
        assert_eq!(
            check_argv_for(stage, &none, &id()),
            Err(GuardError::OperandCount(stage, 0))
        );
    }
}

/// The dependency stages read `basedb/` of their own transaction only:
/// not the system's `db/`, not another build's.
#[test]
fn the_dependency_stages_name_their_own_basedb() {
    let other: TransactionId = OTHER.parse().unwrap();
    for (stage, argv) in [
        (
            Stage::DepsPlan,
            DepsResolve::plan_step(&id(), &names(&["a"])).unwrap(),
        ),
        (
            Stage::DepsDownload,
            DepsResolve::download_step(&id(), &names(&["a"])).unwrap(),
        ),
    ] {
        assert_eq!(check_argv_for(stage, argv.as_slice(), &id()), Ok(()));
        assert!(matches!(
            check_argv_for(stage, argv.as_slice(), &other),
            Err(GuardError::ForeignTransaction(..))
        ));
        let mut parts = argv.as_slice().to_vec();
        for wrong in [
            format!("/run/hyprnux-store/{ID}/db"),
            format!("/run/hyprnux-store/{ID}/basedb/"),
            "/var/lib/pacman".to_string(),
            BASE_DB.to_string(),
        ] {
            parts[2] = OsString::from(&wrong);
            assert!(
                matches!(
                    check_argv_for(stage, &parts, &id()),
                    Err(GuardError::WrongValue(..))
                ),
                "{stage:?} {wrong}"
            );
        }
        // And no `--root` beside it.
        assert!(
            check_argv_for(stage, &with_options(&argv, &["--root", BASE_TREE]), &id()).is_err()
        );
    }
}

/// `--root` is the base tree, byte for byte, and its databases are the
/// base's: no other root and no other `--dbpath`, so a base stage never
/// writes the system's own databases.
#[test]
fn a_base_stage_takes_the_base_tree_only() {
    for (stage, argv) in [
        (Stage::BasePlan, BaseSync::plan_step(&id())),
        (Stage::BaseDownload, BaseSync::download_step(&id())),
        (Stage::BaseCommit, BaseSync::commit_step(&id())),
    ] {
        let parts = strings(&argv);
        assert_eq!(check_argv_for(stage, &os(&parts), &id()), Ok(()));
        let swapped = |at: usize, value: &str| {
            let mut parts = parts.clone();
            parts[at] = value.to_string();
            check_argv_for(stage, &os(&parts), &id())
        };
        for root in [
            "/",
            "/var/lib/hyprnux-store/aurbuild/base/",
            "/var/lib/hyprnux-store/aurbuild/base/.",
            "/var/lib/hyprnux-store/aurbuild/trees/00112233445566778899aabbccddeeff/x",
            "/var/lib/hyprnux-store/aurbuild/base/../base",
            "var/lib/hyprnux-store/aurbuild/base",
        ] {
            assert_eq!(
                swapped(2, root),
                Err(GuardError::WrongValue(stage, "--root".into(), root.into())),
                "{stage:?} {root}"
            );
        }
        for db in [
            "/var/lib/pacman",
            "/var/lib/hyprnux-store/aurbuild/base/var/lib/pacman/",
            &format!("/run/hyprnux-store/{ID}/db"),
        ] {
            assert_eq!(
                swapped(4, db),
                Err(GuardError::WrongValue(stage, "--dbpath".into(), db.into())),
                "{stage:?} {db}"
            );
        }
        // `--root=` glued on is the same option and value.
        let mut glued = parts.clone();
        glued.splice(1..3, [format!("--root={BASE_TREE}")]);
        assert_eq!(check_argv_for(stage, &os(&glued), &id()), Ok(()));
        // The short spelling and `--sysroot` are not the base stages'.
        let mut short = parts.clone();
        short[1] = "-r".to_string();
        assert_eq!(
            check_argv_for(stage, &os(&short), &id()),
            Err(GuardError::NotAllowed(stage, "-r".into()))
        );
        let mut sysroot = parts.clone();
        sysroot[1] = "--sysroot".to_string();
        assert_eq!(
            check_argv_for(stage, &os(&sysroot), &id()),
            Err(GuardError::NotAllowed(stage, "--sysroot".into()))
        );
        // Without `--root`, the stage is not itself.
        let mut rootless = parts.clone();
        rootless.drain(1..3);
        assert_eq!(
            check_argv_for(stage, &os(&rootless), &id()),
            Err(GuardError::MissingOption(stage, "--root".into()))
        );
    }
}

/// The base stages install exactly the base: the three packages, in order,
/// each from its own repository.
#[test]
fn a_base_stage_takes_the_base_packages_only() {
    for (stage, argv) in [
        (Stage::BasePlan, BaseSync::plan_step(&id())),
        (Stage::BaseDownload, BaseSync::download_step(&id())),
        (Stage::BaseCommit, BaseSync::commit_step(&id())),
    ] {
        let parts = strings(&argv);
        let at = parts.iter().position(|part| part == "--").unwrap();
        let with = |operands: &[&str]| {
            let mut parts = parts[..=at].to_vec();
            parts.extend(operands.iter().map(|o| o.to_string()));
            check_argv_for(stage, &os(&parts), &id())
        };
        assert_eq!(with(&BASE_OPERANDS[1..]), Ok(()));
        for (operands, bad) in [
            (
                &["core/base-devel", "extra/git", "core/archlinux-keyring"][..],
                "extra/git",
            ),
            (
                &["base-devel", "core/archlinux-keyring", "extra/git"],
                "base-devel",
            ),
            (
                &["core/base-devel", "core/archlinux-keyring", "core/git"],
                "core/git",
            ),
            (
                &["core/base-devel", "core/archlinux-keyring", "extra/vlc"],
                "extra/vlc",
            ),
        ] {
            assert_eq!(
                with(operands),
                Err(GuardError::BadOperand(bad.into())),
                "{stage:?} {operands:?}"
            );
        }
        assert_eq!(
            with(&["core/base-devel", "core/archlinux-keyring"]),
            Err(GuardError::OperandCount(stage, 2))
        );
        assert_eq!(
            with(&[
                "core/base-devel",
                "core/archlinux-keyring",
                "extra/git",
                "extra/vlc"
            ]),
            Err(GuardError::OperandCount(stage, 4))
        );
        assert_eq!(with(&[]), Err(GuardError::OperandCount(stage, 0)));
    }
}

/// The `--root` exception does not reach any other stage: every other
/// stage's own argv, given the base tree as its root in each spelling, is
/// refused, and so is `--sysroot` everywhere.
#[test]
fn no_other_stage_takes_the_base_root() {
    let (_scratch, copy) = fixture_copy("argv-aurbuild-root");
    let glued = format!("--root={BASE_TREE}");
    let short = format!("-r{BASE_TREE}");
    let sysroot = format!("--sysroot={BASE_TREE}");
    let mut others = 0;
    let mut stages = one_per_stage(&copy);
    for mode in [RemoveMode::WithOrphans, RemoveMode::TargetsOnly] {
        let remove = PackageRemove::new(vec!["a".parse().unwrap()], mode);
        stages.push((remove.preview_stage(), copy.remove_query(&remove).argv()));
    }
    for (stage, argv) in stages {
        for form in [
            &["--root", BASE_TREE][..],
            &[glued.as_str()],
            &["-r", BASE_TREE],
            &[short.as_str()],
            &[sysroot.as_str()],
        ] {
            let got = check_argv(stage, &with_options(&argv, form));
            if stage.moves_root() && form[0].starts_with("--root") {
                assert_eq!(
                    got,
                    Err(GuardError::Repeated(stage, "--root".into())),
                    "{stage:?} {form:?}"
                );
            } else {
                assert!(
                    matches!(got, Err(GuardError::NotAllowed(..))),
                    "{stage:?} {form:?} {got:?}"
                );
            }
        }
        others += usize::from(!stage.moves_root());
    }
    assert_eq!(others, Stage::ALL.len() - 3);
}

/// The rule behind the allow-lists: an option that moves pacman's root
/// passes only in a base stage, only as `--root <Base>`, whatever any
/// allow-list says. Checked on readings alone, so a widened allow-list
/// would still be refused here.
#[test]
fn the_root_rule_keeps_the_exception_to_the_base_stages() {
    let reading_of = |extra: &[&str]| -> Vec<OsString> {
        let mut parts = vec![OsString::from("/usr/bin/pacman")];
        parts.extend(extra.iter().map(OsString::from));
        parts
    };
    let base = reading_of(&["--root", BASE_TREE, "-Su"]);
    let base = read_argv(&base).unwrap();
    for stage in Stage::ALL {
        let got = refuse_moved_root(stage, &base);
        if stage.moves_root() {
            assert_eq!(got, Ok(()), "{stage:?}");
        } else {
            assert_eq!(
                got,
                Err(GuardError::MovedRoot(stage, "--root".into())),
                "{stage:?}"
            );
        }
    }
    let base_stages = Stage::ALL
        .into_iter()
        .filter(|stage| stage.moves_root())
        .collect::<Vec<_>>();
    assert_eq!(
        base_stages,
        [Stage::BasePlan, Stage::BaseDownload, Stage::BaseCommit]
    );
    for (extra, option) in [
        (&["--root", "/"][..], "--root"),
        (
            &["--root", "/var/lib/hyprnux-store/aurbuild/base/"],
            "--root",
        ),
        (&["-r", BASE_TREE], "-r"),
        (&["--sysroot", BASE_TREE], "--sysroot"),
        (&["--root", BASE_TREE, "--sysroot", "/"], "--sysroot"),
    ] {
        let parts = reading_of(extra);
        let reading = read_argv(&parts).unwrap();
        for stage in &base_stages {
            assert_eq!(
                refuse_moved_root(*stage, &reading),
                Err(GuardError::MovedRoot(*stage, option.into())),
                "{stage:?} {extra:?}"
            );
        }
    }
    // A stage without any of these options passes the rule.
    let plain = reading_of(&["-Su", "--needed"]);
    for stage in Stage::ALL {
        assert_eq!(
            refuse_moved_root(stage, &read_argv(&plain).unwrap()),
            Ok(())
        );
    }
}
