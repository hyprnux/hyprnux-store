//! The tests of the pacman argv builders and of their guard.

use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::path::Path;

use super::guard::{
    long_option, read_argv, Spelling, Takes, Value, LONG_OPTIONS, SHORT_FLAGS, SHORT_VALUES,
};
use super::*;
use crate::backend::pacman::dbcopy::RuntimeDbCopy;
use crate::ident::{PackageName, TransactionId};
use crate::test_support::fixture_copy;

/// Pinned targets, from `repo/name` texts.
fn pkgs(names: &[&str]) -> Vec<InstallTarget> {
    names
        .iter()
        .map(|n| InstallTarget::pinned_for_test(n.parse().unwrap()))
        .collect()
}

/// Targets that name the package alone.
fn bare(names: &[&str]) -> Vec<InstallTarget> {
    names
        .iter()
        .map(|n| InstallTarget::ByName(n.parse().unwrap()))
        .collect()
}

fn strings(argv: &Argv) -> Vec<String> {
    argv.as_slice()
        .iter()
        .map(|a| a.to_str().unwrap().to_string())
        .collect()
}

fn os(parts: &[&str]) -> Vec<OsString> {
    parts.iter().map(OsString::from).collect()
}

#[test]
fn install_is_the_syu_form_with_exact_argv() {
    let argv = SyncInstall::new(pkgs(&["extra/vlc", "multilib/steam"])).argv();
    assert_eq!(
        strings(&argv),
        [
            "/usr/bin/pacman",
            "-Syu",
            "--needed",
            "--",
            "extra/vlc",
            "multilib/steam"
        ]
    );
    assert_eq!(argv.program(), "/usr/bin/pacman");
    assert_eq!(argv.args().len(), 5);
}

#[test]
fn install_with_no_target_is_the_system_update() {
    assert_eq!(
        strings(&SyncInstall::new(vec![]).argv()),
        ["/usr/bin/pacman", "-Syu", "--needed"]
    );
}

#[test]
fn a_plan_query_is_a_print_run_on_the_private_copy() {
    let (_scratch, copy) = fixture_copy("argv-plan");
    let argv = copy.plan_query(pkgs(&["extra/vlc"])).argv();
    assert_eq!(
        strings(&argv),
        [
            "/usr/bin/pacman".to_string(),
            "--dbpath".to_string(),
            copy.path().to_str().unwrap().to_string(),
            "--logfile".to_string(),
            "/dev/null".to_string(),
            "-Sup".to_string(),
            "--needed".to_string(),
            "--print-format".to_string(),
            "%r/%n %v %s".to_string(),
            "--".to_string(),
            "extra/vlc".to_string(),
        ]
    );
    assert!(copy.path().is_absolute());
    assert!(copy.path().ends_with("hyprnux-store/pacman"));
}

#[test]
fn targets_always_follow_a_double_dash() {
    let (_scratch, copy) = fixture_copy("argv-dashdash");
    let install = SyncInstall::new(pkgs(&["extra/a", "core/b"]));
    let query = copy.plan_query(pkgs(&["extra/a", "core/b"]));
    assert_eq!(install.targets(), &pkgs(&["extra/a", "core/b"])[..]);
    assert_eq!(query.targets(), &pkgs(&["extra/a", "core/b"])[..]);
    for argv in [
        install.argv(),
        install.download_step(&helper_db()),
        install.commit_step(),
        query.argv(),
    ] {
        let dashes = argv.as_slice().iter().position(|a| a == "--").unwrap();
        assert_eq!(
            &argv.as_slice()[dashes + 1..],
            &os(&["extra/a", "core/b"])[..]
        );
        // No target leaks before the `--`.
        assert!(argv.as_slice()[..dashes]
            .iter()
            .all(|a| a != "extra/a" && a != "core/b"));
    }
}

#[test]
fn targets_render_pinned_and_by_name_after_the_double_dash() {
    let (_scratch, copy) = fixture_copy("argv-mixed");
    let mut targets = pkgs(&["hyprnux-pro/vlc"]);
    targets.extend(bare(&["firefox"]));
    assert!(targets[0].is_pinned() && !targets[1].is_pinned());
    let install = SyncInstall::new(targets.clone());
    let query = copy.plan_query(targets);
    for argv in [
        install.argv(),
        install.download_step(&helper_db()),
        install.commit_step(),
        query.argv(),
    ] {
        let dashes = argv.as_slice().iter().position(|a| a == "--").unwrap();
        // A pin is `repo/name`, a bare target has no slash.
        assert_eq!(
            &argv.as_slice()[dashes + 1..],
            &os(&["hyprnux-pro/vlc", "firefox"])[..]
        );
        assert!(argv.as_slice()[..dashes]
            .iter()
            .all(|a| a != "hyprnux-pro/vlc" && a != "firefox"));
    }
}

const TEST_ID: &str = "00112233445566778899aabbccddeeff";

fn helper_db() -> HelperDbPath {
    HelperDbPath::new(&TEST_ID.parse().unwrap())
}

#[test]
fn the_root_steps_are_the_documented_commands() {
    let install = SyncInstall::new(pkgs(&["extra/vlc"]));
    assert_eq!(
        strings(&install.download_step(&helper_db())),
        [
            "/usr/bin/pacman",
            "--dbpath",
            "/run/hyprnux-store/00112233445566778899aabbccddeeff/db",
            "-Syuw",
            "--needed",
            "--noconfirm",
            "--ask",
            "64",
            "--",
            "extra/vlc"
        ]
    );
    assert_eq!(
        strings(&install.commit_step()),
        [
            "/usr/bin/pacman",
            "--noprogressbar",
            "-Su",
            "--needed",
            "--",
            "extra/vlc"
        ]
    );
}

/// Before the helper picked its id, the download step reads as the line it
/// will run with `<id>` in the id's place, and nothing else differs; no
/// argv can hold that word.
#[test]
fn a_planned_download_step_reads_with_a_word_for_the_id() {
    for targets in [pkgs(&["extra/vlc", "core/glibc"]), bare(&["vlc"]), vec![]] {
        let install = SyncInstall::new(targets);
        let planned = install.download_step_for_reading();
        let real = install.download_step(&helper_db()).display_for_reading();
        assert_eq!(
            planned.replacen(
                "'/run/hyprnux-store/<id>/db'",
                "/run/hyprnux-store/00112233445566778899aabbccddeeff/db",
                1
            ),
            real
        );
        assert_ne!(planned, real);
    }
    assert_eq!(
        SyncInstall::new(pkgs(&["extra/vlc"])).download_step_for_reading(),
        "/usr/bin/pacman --dbpath '/run/hyprnux-store/<id>/db' -Syuw --needed --noconfirm \
         --ask 64 -- extra/vlc"
    );
    let mut parts = strings(&SyncInstall::new(pkgs(&["extra/vlc"])).download_step(&helper_db()));
    parts[2] = format!("{HELPER_RUN_DIR}/{PLANNED_ID}/db");
    let parts: Vec<OsString> = parts.into_iter().map(OsString::from).collect();
    assert!(check_argv(Stage::Download, &parts).is_err());
}

/// The commit never refreshes: the helper has already installed its own
/// validated databases, and `-Su` is still a full upgrade.
#[test]
fn the_commit_is_su_without_a_refresh() {
    for names in [&[][..], &["extra/vlc"], &["extra/a", "core/b"]] {
        let argv = SyncInstall::new(pkgs(names)).commit_step();
        let options: Vec<&OsString> = argv
            .args()
            .iter()
            .take_while(|part| *part != "--")
            .collect();
        assert!(options.contains(&&OsString::from("-Su")), "{options:?}");
        assert!(options.iter().all(|part| {
            let text = part.to_str().unwrap();
            text.starts_with("--") || !text.contains('y')
        }));
        assert!(!options.contains(&&OsString::from("--ask")));
        assert_eq!(check_sync_guard(argv.as_slice()), Ok(()));
    }
}

/// The download step answers a key import No, and nothing else: exactly
/// one `--ask`, whose value is the key-import bit (1 << 6) alone. The
/// commit has none, and the guard reads `--ask` as an option with a value.
#[test]
fn only_the_download_step_asks_for_the_key_import_answer() {
    assert_eq!(DOWNLOAD_ASK, 64);
    assert_eq!(ALPM_QUESTION_IMPORT_KEY.count_ones(), 1);
    for names in [&[][..], &["extra/vlc"], &["extra/a", "core/b"]] {
        let install = SyncInstall::new(pkgs(names));
        let download = install.download_step(&helper_db());
        let options: Vec<&OsString> = download
            .args()
            .iter()
            .take_while(|part| *part != "--")
            .collect();
        let asks: Vec<usize> = (0..options.len())
            .filter(|at| options[*at] == "--ask")
            .collect();
        assert_eq!(asks.len(), 1, "{options:?}");
        assert_eq!(options[asks[0] + 1], "64", "{options:?}");
        assert_eq!(options.iter().filter(|part| **part == "64").count(), 1);
        assert_eq!(check_sync_guard(download.as_slice()), Ok(()));
        // The commit, the plan and the human command carry no `--ask`.
        let (_scratch, copy) = fixture_copy("argv-ask");
        for argv in [
            install.commit_step(),
            install.argv(),
            copy.plan_query(pkgs(names)).argv(),
        ] {
            assert!(
                !argv.args().iter().any(|part| part == "--ask"),
                "{}",
                display_for_reading(&argv)
            );
        }
    }
    // `--ask` takes the next argument: a refresh hidden in its value is
    // no upgrade, and a missing value is refused.
    assert_eq!(
        check_sync_guard(&os(&["pacman", "-Sy", "--ask", "-u"])),
        Err(GuardError::PartialUpgrade)
    );
    assert_eq!(
        check_sync_guard(&os(&["pacman", "-Syu", "--ask", "64"])),
        Ok(())
    );
    assert_eq!(
        check_sync_guard(&os(&["pacman", "-Syu", "--ask=64"])),
        Ok(())
    );
    assert!(matches!(
        check_sync_guard(&os(&["pacman", "-Syu", "--ask"])),
        Err(GuardError::MissingValue(_))
    ));
}

/// The preview is the root commands without the helper's flags: same
/// program, same upgrade, same targets, nothing else added or lost.
#[test]
fn the_preview_is_what_the_helper_runs_minus_its_own_flags() {
    // What the helper adds, the `-w` it folds into the `-Syu` cluster, and
    // the refresh the commit leaves out (its databases are installed by
    // the helper instead, so a human's copy keeps the `y`).
    let without_helper_flags = |argv: &Argv| -> Vec<String> {
        let mut kept = Vec::new();
        let mut parts = strings(argv).into_iter();
        while let Some(part) = parts.next() {
            match part.as_str() {
                "--dbpath" => {
                    let _ = parts.next();
                }
                "--noconfirm" | "--noprogressbar" => {}
                "--ask" => {
                    let _ = parts.next();
                }
                "-Syuw" | "-Su" => kept.push("-Syu".to_string()),
                _ => kept.push(part),
            }
        }
        kept
    };
    for names in [&[][..], &["extra/vlc"], &["extra/a", "core/b"]] {
        let install = SyncInstall::new(pkgs(names));
        let preview = strings(&install.argv());
        assert_eq!(
            without_helper_flags(&install.download_step(&helper_db())),
            preview
        );
        assert_eq!(without_helper_flags(&install.commit_step()), preview);
    }
}

#[test]
fn a_helper_db_path_is_the_transaction_folder_and_nothing_else() {
    assert_eq!(
        helper_db().as_os_str(),
        "/run/hyprnux-store/00112233445566778899aabbccddeeff/db"
    );
    let long = "f".repeat(crate::ident::TRANSACTION_ID_MAX);
    assert_eq!(
        HelperDbPath::new(&long.parse().unwrap()).as_os_str(),
        format!("/run/hyprnux-store/{long}/db").as_str()
    );
}

/// The id is the only input, and a hostile one never gets that far. There
/// is no constructor taking a path or a `RuntimeDbCopy`: the user's copy
/// under `$XDG_RUNTIME_DIR` is not a possible `--dbpath` of a root run.
#[test]
fn a_hostile_transaction_id_is_refused_before_it_can_name_a_path() {
    for hostile in [
        "../x",
        "../00112233445566778899aabbccddeeff",
        "a/b",
        "00112233445566778899aabbccddeeff/..",
        ".",
        "..",
        "",
        "00112233445566778899aabbccddeef\0",
        "00112233445566778899AABBCCDDEEFF",
        "/run/user/1000/hyprnux-store/pacman",
        &"0".repeat(crate::ident::TRANSACTION_ID_MAX + 1),
    ] {
        assert!(hostile.parse::<TransactionId>().is_err(), "{hostile:?}");
    }
}

#[test]
fn a_helper_db_path_is_never_the_users_copy() {
    let (_scratch, copy) = fixture_copy("argv-helper-db");
    let root_run = HelperDbPath::new(&TEST_ID.parse().unwrap());
    assert!(!Path::new(root_run.as_os_str()).starts_with(copy.path()));
    assert!(Path::new(root_run.as_os_str()).starts_with(HELPER_RUN_DIR));
    // And a plan on the copy is a different, unprivileged argv.
    let plan = copy.plan_query(pkgs(&["extra/a"])).argv();
    assert!(!plan.args().iter().any(|part| part == root_run.as_os_str()));
}

/// Every builder, over every shape of targets: none yields a refresh
/// without the upgrade, and every `Argv::new` call went through the
/// guard.
#[test]
fn no_builder_can_emit_sy_without_u() {
    let (_scratch, copy) = fixture_copy("argv-no-sy");
    let mixed = {
        let mut targets = pkgs(&["extra/a"]);
        targets.extend(bare(&["b", "c"]));
        targets
    };
    let shapes = [
        vec![],
        pkgs(&["extra/a"]),
        pkgs(&["extra/a", "core/b", "multilib/c"]),
        bare(&["a"]),
        mixed,
    ];
    for targets in shapes {
        let install = SyncInstall::new(targets.clone());
        let keyring = keyring_update();
        let outputs = [
            install.argv(),
            install.download_step(&helper_db()),
            install.commit_step(),
            copy.plan_query(targets.clone()).argv(),
            keyring.download_step(),
            keyring.install_step(&keyring_file()),
        ];
        for argv in outputs {
            assert_eq!(
                check_sync_guard(argv.as_slice()),
                Ok(()),
                "{}",
                display_for_reading(&argv)
            );
            // Whatever carries a `y` carries the `u`.
            for part in argv.args() {
                let text = part.to_str().unwrap();
                if text == "--" {
                    break;
                }
                if text.starts_with('-') && !text.starts_with("--") && text.contains('y') {
                    assert!(text.contains('u'), "{text}");
                }
            }
        }
    }
    // The command for a human carries the refresh together with the
    // upgrade, and the commit carries the upgrade with no refresh.
    let install = SyncInstall::new(pkgs(&["extra/a"]));
    assert!(install.argv().args().contains(&OsString::from("-Syu")));
    assert!(install
        .commit_step()
        .args()
        .contains(&OsString::from("-Su")));
}

fn keyring_update() -> KeyringUpdate {
    KeyringUpdate::new(&TEST_ID.parse().unwrap())
}

fn keyring_file() -> PackageFileName {
    "archlinux-keyring-20260909-1-any.pkg.tar.zst"
        .parse()
        .unwrap()
}

#[test]
fn the_keyring_download_names_arch_s_core_on_purpose() {
    let download = strings(&keyring_update().download_step());
    assert_eq!(download.last().unwrap(), "core/archlinux-keyring");
    assert_eq!(
        download.last().unwrap(),
        &ARCH_KEYRING.repo_pkg().to_string()
    );
    // The generic path never qualifies it: by name, pacman picks.
    let generic = SyncInstall::new(vec![InstallTarget::ByName(
        "archlinux-keyring".parse().unwrap(),
    )]);
    assert_eq!(
        strings(&generic.argv()).last().unwrap(),
        "archlinux-keyring"
    );
}

#[test]
fn the_keyring_steps_are_the_documented_commands() {
    let keyring = keyring_update();
    assert_eq!(
        strings(&keyring.download_step()),
        [
            "/usr/bin/pacman",
            "--dbpath",
            "/run/hyprnux-store/00112233445566778899aabbccddeeff/db",
            "--cachedir",
            "/run/hyprnux-store/00112233445566778899aabbccddeeff/cache",
            "-Sw",
            "--noconfirm",
            "--ask",
            "64",
            "--",
            "core/archlinux-keyring"
        ]
    );
    assert_eq!(
        strings(&keyring.install_step(&keyring_file())),
        [
            "/usr/bin/pacman",
            "--noprogressbar",
            "-U",
            "--",
            "/run/hyprnux-store/00112233445566778899aabbccddeeff/cache/\
             archlinux-keyring-20260909-1-any.pkg.tar.zst"
        ]
    );
    assert_eq!(
        keyring.cache_dir().as_os_str(),
        "/run/hyprnux-store/00112233445566778899aabbccddeeff/cache"
    );
}

/// The keyring download refreshes nothing (no `y` anywhere in its
/// options: it resolves against the databases the update's download
/// step fetched) and upgrades nothing (no `u`); the install is `-U` of
/// one file.
#[test]
fn the_keyring_download_neither_refreshes_nor_upgrades() {
    let keyring = keyring_update();
    let download = keyring.download_step();
    let options: Vec<String> = strings(&download)
        .into_iter()
        .skip(1)
        .take_while(|part| part != "--")
        .collect();
    for option in options
        .iter()
        .filter(|o| o.starts_with('-') && !o.starts_with("--"))
    {
        assert!(!option.contains('y') && !option.contains('u'), "{option}");
    }
    assert!(!options
        .iter()
        .any(|o| o == "--refresh" || o == "--sysupgrade"));
    let install = strings(&keyring.install_step(&keyring_file()));
    assert_eq!(
        install
            .iter()
            .filter(|part| part.starts_with('-'))
            .collect::<Vec<_>>(),
        ["--noprogressbar", "-U", "--"]
    );
    assert_eq!(
        Path::new(install.last().unwrap()).parent().unwrap(),
        Path::new(keyring.cache_dir().as_os_str())
    );
}

/// No builder can emit a key operation, whatever its targets.
#[test]
fn no_builder_emits_a_key_command() {
    let (_scratch, copy) = fixture_copy("argv-no-key");
    let keyring = keyring_update();
    let targets = pkgs(&["core/archlinux-keyring", "extra/a"]);
    let install = SyncInstall::new(targets.clone());
    for argv in [
        install.argv(),
        install.download_step(&helper_db()),
        install.commit_step(),
        copy.plan_query(targets).argv(),
        keyring.download_step(),
        keyring.install_step(&keyring_file()),
    ] {
        for part in strings(&argv) {
            for banned in [
                "--recv-keys",
                "--lsign-key",
                "--populate",
                "pacman-key",
                "--refresh-keys",
            ] {
                assert!(!part.contains(banned), "{}", display_for_reading(&argv));
            }
        }
        assert_eq!(argv.program(), PACMAN);
    }
}

/// Every path the keyring steps name, the program aside, lies in this
/// transaction's folder: never pacman's shared cache, never the user's
/// copy.
#[test]
fn the_keyring_steps_name_only_the_transaction_folder() {
    let keyring = keyring_update();
    let folder = Path::new(HELPER_RUN_DIR).join(TEST_ID);
    for argv in [
        keyring.download_step(),
        keyring.install_step(&keyring_file()),
    ] {
        for part in argv.args() {
            let text = part.to_str().unwrap();
            if text.contains('/') && !text.starts_with("core/") {
                let path = Path::new(text);
                assert!(path.starts_with(&folder), "{text}");
                assert!(!text.contains(".."), "{text}");
                assert!(!path.starts_with("/var/cache/pacman"), "{text}");
            }
        }
    }
    assert_ne!(
        Path::new(keyring.cache_dir().as_os_str()),
        Path::new(helper_db().as_os_str())
    );
    let long = "f".repeat(crate::ident::TRANSACTION_ID_MAX);
    assert_eq!(
        HelperCacheDir::new(&long.parse().unwrap()).as_os_str(),
        format!("/run/hyprnux-store/{long}/cache").as_str()
    );
}

/// The detector itself, so the proof above cannot pass vacuously: it
/// names every spelling of a lone refresh.
#[test]
fn the_guard_recognises_a_lone_refresh() {
    for lone in [
        &["pacman", "-Sy"][..],
        &["pacman", "-Sy", "--needed", "--", "extra/a"],
        &["pacman", "-yS", "--", "extra/a"],
        &["pacman", "-Syy", "--", "extra/a"],
        &["pacman", "-Syp"],
        &["pacman", "-S", "-y"],
        &["pacman", "-S", "--refresh", "--", "extra/a"],
        &["pacman", "-Sy", "-p"],
        &["pacman", "--sync", "--refresh"],
        // A `u` that is the value of another option is no upgrade.
        &["pacman", "-Syr/usr"],
        &["pacman", "-Syr", "-u"],
        &["pacman", "-Sy", "--config", "-u"],
        &["pacman", "-Sy", "--dbpath", "-Syu"],
        &["pacman", "-Syb", "u"],
        &["pacman", "-Sy", "--ignore=u"],
        // And a refresh with an unrelated operation is still refused.
        &["pacman", "-y"],
        &["pacman", "-Qy"],
    ] {
        assert_eq!(
            check_sync_guard(&os(lone)),
            Err(GuardError::PartialUpgrade),
            "{lone:?}"
        );
    }
    for fine in [
        &["pacman", "-Syu"][..],
        &["pacman", "-Su", "--needed", "--", "extra/a"],
        &["pacman", "-Syyu"],
        &["pacman", "-Suy"],
        &["pacman", "-Sy", "-u"],
        &["pacman", "-S", "--refresh", "--sysupgrade"],
        &["pacman", "-Sup"],
        &["pacman", "-S", "--needed", "--", "extra/a"],
        &["pacman", "-Q"],
        &[
            "pacman",
            "-Syuw",
            "--dbpath",
            "/x",
            "--needed",
            "--noconfirm",
        ],
        // The value of an option can be anything, even a refresh.
        &["pacman", "-Syu", "--config", "-y"],
        &["pacman", "-Syur/y"],
        &["pacman", "-Sup", "--print-format", "%r/%n"],
        // The file databases refresh on their own, by design.
        &["pacman", "-Fy"],
        &["pacman", "--files", "--refresh"],
        // After `--` it is a target, not an option.
        &["pacman", "-S", "--", "-Sy"],
        // The program itself is not an option.
        &["-y"],
    ] {
        assert_eq!(check_sync_guard(&os(fine)), Ok(()), "{fine:?}");
    }
    // `-F` with `-S` is not a file refresh.
    assert_eq!(
        check_sync_guard(&os(&["pacman", "-FSy"])),
        Err(GuardError::PartialUpgrade)
    );
}

/// What the guard cannot read it refuses, rather than guess.
#[test]
fn the_guard_refuses_what_it_cannot_read() {
    for unknown in [
        // Made up, an unknown short letter, an ambiguous abbreviation.
        &["pacman", "-Syu", "--nosuchoption"][..],
        &["pacman", "-Syu", "-Z"],
        &["pacman", "-Syu", "--re"],
    ] {
        assert!(
            matches!(
                check_sync_guard(&os(unknown)),
                Err(GuardError::UnknownOption(_))
            ),
            "{unknown:?}"
        );
    }
    // An abbreviation pacman would read as one option: refused, naming
    // it, a refresh or an upgrade spelled short included.
    for (given, meant) in [
        ("--refre", "--refresh"),
        ("--ref", "--refresh"),
        ("--sysu", "--sysupgrade"),
        ("--noconf", "--noconfirm"),
        ("--overw=/*", "--overwrite"),
        ("--need=1", "--needed"),
    ] {
        for parts in [
            &["pacman", "-Syu", given][..],
            &["pacman", "-S", given],
            &["pacman", "-Sy", given],
        ] {
            assert_eq!(
                check_sync_guard(&os(parts)),
                Err(GuardError::Abbreviated {
                    given: given.into(),
                    meant: meant.into()
                }),
                "{parts:?}"
            );
        }
    }
    // A value given to an option that takes none.
    assert!(matches!(
        check_sync_guard(&os(&["pacman", "-Syu", "--needed=1"])),
        Err(GuardError::UnknownOption(_))
    ));
    // An option that needs a value, last.
    assert!(matches!(
        check_sync_guard(&os(&["pacman", "-Syu", "--dbpath"])),
        Err(GuardError::MissingValue(_))
    ));
    assert!(matches!(
        check_sync_guard(&os(&["pacman", "-Syub"])),
        Err(GuardError::MissingValue(_))
    ));
    // `--debug` takes a value only after `=`.
    assert_eq!(
        check_sync_guard(&os(&["pacman", "-Syu", "--debug"])),
        Ok(())
    );
    assert_eq!(
        check_sync_guard(&os(&["pacman", "-Syu", "--debug=2"])),
        Ok(())
    );
}

#[test]
#[should_panic(expected = "partial upgrade")]
fn the_constructor_refuses_a_lone_refresh() {
    let _ = Argv::new(
        Stage::Shown,
        os(&["/usr/bin/pacman", "-Sy", "--", "extra/a"]),
    );
}

#[test]
#[should_panic(expected = "unknown option")]
fn the_constructor_refuses_an_option_it_cannot_read() {
    let _ = Argv::new(Stage::Shown, os(&["/usr/bin/pacman", "-Syu", "--surprise"]));
}

#[test]
#[should_panic(expected = "--overwrite is not allowed in Commit")]
fn the_constructor_refuses_an_option_its_stage_does_not_allow() {
    let _ = Argv::new(
        Stage::Commit,
        os(&[
            "/usr/bin/pacman",
            "--noprogressbar",
            "-Su",
            "--needed",
            "--overwrite",
            "/*",
        ]),
    );
}

/// Every builder's argv with the stage it was built for, over every
/// shape of targets.
fn production(copy: &RuntimeDbCopy) -> Vec<(Stage, Argv)> {
    let mut all = Vec::new();
    let mut mixed = pkgs(&["extra/a"]);
    mixed.extend(bare(&["b"]));
    for targets in [vec![], pkgs(&["extra/a"]), bare(&["a"]), mixed] {
        let install = SyncInstall::new(targets.clone());
        all.push((Stage::Shown, install.argv()));
        all.push((Stage::Plan, copy.plan_query(targets).argv()));
        all.push((Stage::Download, install.download_step(&helper_db())));
        all.push((Stage::Commit, install.commit_step()));
    }
    let keyring = keyring_update();
    all.push((Stage::KeyringDownload, keyring.download_step()));
    all.push((Stage::KeyringInstall, keyring.install_step(&keyring_file())));
    let own = test_id();
    for targets in [
        vec![],
        root_targets(&["extra/a"]),
        root_targets(&["a"]),
        root_targets(&["extra/a", "b"]),
    ] {
        let sync = RootSync::new(targets);
        all.push((Stage::RootPlan, sync.plan_step(&own)));
        all.push((Stage::Download, sync.download_step(&own)));
        all.push((Stage::Commit, sync.commit_step(&own)));
    }
    for names in [&["a"][..], &["a", "b"]] {
        let names: Vec<PackageName> = names.iter().map(|n| n.parse().unwrap()).collect();
        for mode in [RemoveMode::WithOrphans, RemoveMode::TargetsOnly] {
            let remove = RootRemove::new(names.clone(), mode);
            all.push((remove.plan_stage(), remove.plan_step(&own)));
            all.push((remove.commit_stage(), remove.commit_step(&own)));
            let app = PackageRemove::new(names.clone(), mode);
            all.push((remove.plan_stage(), app.plan_step()));
            all.push((remove.commit_stage(), app.commit_step()));
            all.push((app.preview_stage(), copy.remove_query(&app).argv()));
        }
    }
    for (files, deps) in [
        (&["foo-1-1-x86_64.pkg.tar.zst"][..], &[][..]),
        (
            &["foo-1-1-x86_64.pkg.tar.zst", "libfoo-1-1-any.pkg.tar.zst"],
            &["extra/zlib", "core/glibc"],
        ),
    ] {
        let built = built_install(files, deps);
        if let Some(download) = built.deps_download_step(&own) {
            all.push((Stage::BuiltDepsDownload, download));
        }
        all.push((Stage::BuiltInstall, built.install_step(&own)));
        all.push((Stage::BuiltPlan, built.plan_step(&own)));
        all.push((
            Stage::CheckerPlan,
            CheckerPlan::new(built.files().to_vec()).argv(),
        ));
    }
    all.push((Stage::BasePlan, BaseSync::plan_step(&own)));
    all.push((Stage::BaseDownload, BaseSync::download_step(&own)));
    all.push((Stage::BaseCommit, BaseSync::commit_step(&own)));
    for names in [&["a"][..], &["a", "b"]] {
        let names: Vec<PackageName> = names.iter().map(|n| n.parse().unwrap()).collect();
        all.push((
            Stage::DepsPlan,
            DepsResolve::plan_step(&own, &names).unwrap(),
        ));
        all.push((
            Stage::DepsDownload,
            DepsResolve::download_step(&own, &names).unwrap(),
        ));
    }
    all
}

/// An AUR install of `files`, with the plan's repository packages `deps`.
fn built_install(files: &[&str], deps: &[&str]) -> BuiltInstall {
    BuiltInstall::new(
        files.iter().map(|f| f.parse().unwrap()).collect(),
        deps.iter().map(|d| d.parse().unwrap()).collect(),
    )
}

/// The app's removal names the very commands the helper runs: the same
/// part builders, no id in either.
#[test]
fn the_apps_removal_is_the_helpers_removal() {
    let names: Vec<PackageName> = ["vlc", "libvlc"].map(|n| n.parse().unwrap()).to_vec();
    let app = PackageRemove::new(names.clone(), RemoveMode::WithOrphans);
    let root = RootRemove::new(names, RemoveMode::WithOrphans);
    let own = test_id();
    assert_eq!(app.plan_step(), root.plan_step(&own));
    assert_eq!(app.commit_step(), root.commit_step(&own));
    assert_eq!(
        strings(&app.commit_step()),
        [
            "/usr/bin/pacman",
            "--noprogressbar",
            "-Rs",
            "--",
            "vlc",
            "libvlc"
        ]
    );
}

/// The removal's review plan: `-Rsp` on the private copy, nothing else.
#[test]
fn the_removal_preview_reads_the_private_copy() {
    let (_scratch, copy) = fixture_copy("argv-remove-preview");
    let vlc = || vec!["vlc".parse().unwrap()];
    let argv = copy
        .remove_query(&PackageRemove::new(vlc(), RemoveMode::WithOrphans))
        .argv();
    let dbpath = copy.path().to_str().unwrap().to_string();
    assert_eq!(
        strings(&argv),
        [
            "/usr/bin/pacman",
            "--dbpath",
            dbpath.as_str(),
            "--logfile",
            "/dev/null",
            "-Rsp",
            "--print-format",
            "%n",
            "--",
            "vlc",
        ]
    );
    assert!(!Stage::RemovePreview.runs_as_root());
    assert!(!Stage::RemovePreview.changes_system());
    // A repository is not a removal's operand; nor is a relative dbpath.
    let mut parts = argv.as_slice().to_vec();
    *parts.last_mut().unwrap() = OsString::from("extra/vlc");
    assert!(check_argv(Stage::RemovePreview, &parts).is_err());
    let mut parts = argv.as_slice().to_vec();
    parts[2] = OsString::from("run/pacman");
    assert!(check_argv(Stage::RemovePreview, &parts).is_err());
    // `-c`, `-d` and a second `-s` are refused.
    for extra in ["c", "d", "s"] {
        assert!(
            check_argv(Stage::RemovePreview, &bundled(&argv, extra)).is_err(),
            "{extra}"
        );
    }
    // The targets alone: `-Rp`, and the same refusals, `-s` included.
    let alone = copy
        .remove_query(&PackageRemove::new(vlc(), RemoveMode::TargetsOnly))
        .argv();
    assert_eq!(
        strings(&alone),
        [
            "/usr/bin/pacman",
            "--dbpath",
            dbpath.as_str(),
            "--logfile",
            "/dev/null",
            "-Rp",
            "--print-format",
            "%n",
            "--",
            "vlc",
        ]
    );
    assert!(!Stage::RemoveTargetsPreview.runs_as_root());
    assert!(!Stage::RemoveTargetsPreview.changes_system());
    assert!(check_argv(Stage::RemoveTargetsPreview, alone.as_slice()).is_ok());
    assert!(check_argv(Stage::RemovePreview, alone.as_slice()).is_err());
    assert!(check_argv(Stage::RemoveTargetsPreview, argv.as_slice()).is_err());
    for extra in ["c", "d", "s", "n", "u"] {
        assert!(
            check_argv(Stage::RemoveTargetsPreview, &bundled(&alone, extra)).is_err(),
            "{extra}"
        );
    }
}

/// The root helper's own targets, from `repo/name` or name texts.
fn root_targets(texts: &[&str]) -> Vec<RootTarget> {
    texts
        .iter()
        .map(|text| match text.parse() {
            Ok(pkg) => RootTarget::Repo(pkg),
            Err(_) => RootTarget::Name(text.parse().unwrap()),
        })
        .collect()
}

fn test_id() -> TransactionId {
    TEST_ID.parse().unwrap()
}

/// One argv per stage, with a target.
pub(super) fn one_per_stage(copy: &RuntimeDbCopy) -> Vec<(Stage, Argv)> {
    let install = SyncInstall::new(pkgs(&["extra/a"]));
    let keyring = keyring_update();
    vec![
        (Stage::Shown, install.argv()),
        (Stage::Plan, copy.plan_query(pkgs(&["extra/a"])).argv()),
        (Stage::Download, install.download_step(&helper_db())),
        (Stage::Commit, install.commit_step()),
        (Stage::KeyringDownload, keyring.download_step()),
        (Stage::KeyringInstall, keyring.install_step(&keyring_file())),
        (
            Stage::RootPlan,
            RootSync::new(root_targets(&["extra/a"])).plan_step(&test_id()),
        ),
        (
            Stage::RemovePlan,
            RootRemove::new(vec!["a".parse().unwrap()], RemoveMode::WithOrphans)
                .plan_step(&test_id()),
        ),
        (
            Stage::RemoveCommit,
            RootRemove::new(vec!["a".parse().unwrap()], RemoveMode::WithOrphans)
                .commit_step(&test_id()),
        ),
        (
            Stage::RemoveTargetsPlan,
            RootRemove::new(vec!["a".parse().unwrap()], RemoveMode::TargetsOnly)
                .plan_step(&test_id()),
        ),
        (
            Stage::RemoveTargetsCommit,
            RootRemove::new(vec!["a".parse().unwrap()], RemoveMode::TargetsOnly)
                .commit_step(&test_id()),
        ),
        (
            Stage::BuiltDepsDownload,
            built_install(&["foo-1-1-x86_64.pkg.tar.zst"], &["extra/zlib"])
                .deps_download_step(&test_id())
                .unwrap(),
        ),
        (
            Stage::BuiltInstall,
            built_install(&["foo-1-1-x86_64.pkg.tar.zst"], &[]).install_step(&test_id()),
        ),
        (
            Stage::CheckerPlan,
            CheckerPlan::new(vec!["foo-1-1-x86_64.pkg.tar.zst".parse().unwrap()]).argv(),
        ),
        (
            Stage::BuiltPlan,
            built_install(&["foo-1-1-x86_64.pkg.tar.zst"], &[]).plan_step(&test_id()),
        ),
        (Stage::BasePlan, BaseSync::plan_step(&test_id())),
        (Stage::BaseDownload, BaseSync::download_step(&test_id())),
        (Stage::BaseCommit, BaseSync::commit_step(&test_id())),
        (
            Stage::DepsPlan,
            DepsResolve::plan_step(&test_id(), &["a".parse().unwrap()]).unwrap(),
        ),
        (
            Stage::DepsDownload,
            DepsResolve::download_step(&test_id(), &["a".parse().unwrap()]).unwrap(),
        ),
    ]
}

/// `argv` with `extra` inserted just before its `--`, or at the end.
pub(super) fn with_options(argv: &Argv, extra: &[&str]) -> Vec<OsString> {
    let mut parts = argv.as_slice().to_vec();
    let at = parts.iter().position(|p| p == "--").unwrap_or(parts.len());
    parts.splice(at..at, extra.iter().map(OsString::from));
    parts
}

/// `argv` with `tail` appended to its first short cluster (`-Syuw` to
/// `-Syuwd`).
fn bundled(argv: &Argv, tail: &str) -> Vec<OsString> {
    let mut parts = argv.as_slice().to_vec();
    let cluster = parts
        .iter_mut()
        .skip(1)
        .find(|p| {
            let text = p.to_str().unwrap();
            text.starts_with('-') && !text.starts_with("--")
        })
        .unwrap();
    cluster.push(tail);
    parts
}

fn spellings(stage: Stage) -> Vec<String> {
    stage
        .allowed()
        .iter()
        .map(|entry| entry.spelling.to_string())
        .collect()
}

/// Every argv a builder emits passes its own stage and no other, so the
/// stages are told apart.
#[test]
fn every_builder_passes_its_own_stage_only() {
    let (_scratch, copy) = fixture_copy("argv-stages");
    for (stage, argv) in production(&copy) {
        let line = display_for_reading(&argv);
        assert_eq!(check_argv(stage, argv.as_slice()), Ok(()), "{line}");
        for other in Stage::ALL.into_iter().filter(|other| *other != stage) {
            assert!(
                check_argv(other, argv.as_slice()).is_err(),
                "{other:?}: {line}"
            );
        }
    }
}

/// Each allow-list, by name: exactly what its builder emits, in its
/// order. Widening one fails here (and in the builder, whose argv then
/// lacks the new option).
#[test]
fn each_stage_allows_exactly_what_its_builder_emits() {
    let expected: [(Stage, &[&str]); 22] = [
        (Stage::Shown, &["-S", "-y", "-u", "--needed"]),
        (
            Stage::Plan,
            &[
                "--dbpath",
                "--logfile",
                "-S",
                "-u",
                "-p",
                "--needed",
                "--print-format",
            ],
        ),
        (
            Stage::Download,
            &[
                "--dbpath",
                "-S",
                "-y",
                "-u",
                "-w",
                "--needed",
                "--noconfirm",
                "--ask",
            ],
        ),
        (Stage::Commit, &["--noprogressbar", "-S", "-u", "--needed"]),
        (
            Stage::KeyringDownload,
            &["--dbpath", "--cachedir", "-S", "-w", "--noconfirm", "--ask"],
        ),
        (Stage::KeyringInstall, &["--noprogressbar", "-U"]),
        (
            Stage::RootPlan,
            &[
                "--dbpath",
                "--logfile",
                "-S",
                "-u",
                "-p",
                "--needed",
                "--print-format",
            ],
        ),
        (
            Stage::RemovePlan,
            &["--logfile", "-R", "-s", "-p", "--print-format"],
        ),
        (Stage::RemoveCommit, &["--noprogressbar", "-R", "-s"]),
        (
            Stage::RemovePreview,
            &["--dbpath", "--logfile", "-R", "-s", "-p", "--print-format"],
        ),
        (
            Stage::RemoveTargetsPlan,
            &["--logfile", "-R", "-p", "--print-format"],
        ),
        (Stage::RemoveTargetsCommit, &["--noprogressbar", "-R"]),
        (
            Stage::RemoveTargetsPreview,
            &["--dbpath", "--logfile", "-R", "-p", "--print-format"],
        ),
        (
            Stage::BuiltDepsDownload,
            &["--dbpath", "-S", "-w", "--needed", "--noconfirm", "--ask"],
        ),
        (Stage::BuiltInstall, &["--noprogressbar", "-U"]),
        (
            Stage::CheckerPlan,
            &["--dbpath", "--logfile", "-U", "-p", "--print-format"],
        ),
        (
            Stage::BuiltPlan,
            &["--dbpath", "--logfile", "-U", "-p", "--print-format"],
        ),
        (
            Stage::BasePlan,
            &[
                "--root",
                "--dbpath",
                "--cachedir",
                "--logfile",
                "-S",
                "-u",
                "-p",
                "--needed",
                "--print-format",
            ],
        ),
        (
            Stage::BaseDownload,
            &[
                "--root",
                "--dbpath",
                "--cachedir",
                "-S",
                "-u",
                "-w",
                "--needed",
                "--noconfirm",
                "--ask",
            ],
        ),
        (
            Stage::BaseCommit,
            &[
                "--root",
                "--dbpath",
                "--cachedir",
                "--noprogressbar",
                "-S",
                "-u",
                "--needed",
            ],
        ),
        (
            Stage::DepsPlan,
            &[
                "--dbpath",
                "--cachedir",
                "--logfile",
                "-S",
                "-p",
                "--needed",
                "--print-format",
            ],
        ),
        (
            Stage::DepsDownload,
            &[
                "--dbpath",
                "--cachedir",
                "-S",
                "-w",
                "--needed",
                "--noconfirm",
                "--ask",
            ],
        ),
    ];
    assert_eq!(expected.map(|(stage, _)| stage), Stage::ALL);
    for (stage, names) in expected {
        assert_eq!(spellings(stage), names, "{stage:?}");
    }
    let (_scratch, copy) = fixture_copy("argv-exact");
    for (stage, argv) in production(&copy) {
        let read: Vec<String> = read_argv(argv.as_slice())
            .unwrap()
            .options
            .iter()
            .map(|option| option.spelling.to_string())
            .collect();
        assert_eq!(read, spellings(stage), "{}", display_for_reading(&argv));
    }
}

/// The allow-lists agree with pacman's own table: a flag takes no
/// value, a valued option takes one, and no stage allows a short letter
/// that takes a value.
#[test]
fn the_allow_lists_agree_with_pacmans_table() {
    assert_eq!(DOWNLOAD_ASK_ARG, DOWNLOAD_ASK.to_string());
    for stage in Stage::ALL {
        for entry in stage.allowed() {
            match entry.spelling {
                Spelling::Short(letter) => {
                    assert!(SHORT_FLAGS.contains(&letter), "{stage:?} {letter}");
                    assert_eq!(entry.value, Value::None);
                }
                Spelling::Long(name) => {
                    let (full, takes) = long_option(name.as_bytes()).unwrap();
                    assert_eq!(full, name);
                    let wanted = match entry.value {
                        Value::None => Takes::No,
                        Value::AbsolutePath | Value::HelperPath(_) | Value::Exact(_) => {
                            Takes::Value
                        }
                    };
                    assert!(takes == wanted, "{stage:?} --{name}");
                }
            }
        }
    }
}

/// Options no stage allows, each by name, with the spellings that carry
/// it: plain, after `=`, abbreviated. The full name is refused as not
/// allowed, an abbreviation as abbreviated, naming the same option.
const NEVER_ALLOWED: &[(&str, &[&[&str]])] = &[
    // Exact only: every shorter prefix is ambiguous, so unknown.
    ("--disable-sandbox", &[&["--disable-sandbox"]]),
    (
        "--disable-sandbox-filesystem",
        &[&["--disable-sandbox-filesystem"], &["--disable-sandbox-f"]],
    ),
    (
        "--disable-sandbox-syscalls",
        &[&["--disable-sandbox-syscalls"], &["--disable-sandbox-s"]],
    ),
    (
        "--overwrite",
        &[&["--overwrite", "/*"], &["--overwrite=/*"], &["--overw=*"]],
    ),
    (
        "--hookdir",
        &[&["--hookdir", "/h"], &["--hookdir=/h"], &["--hook", "/h"]],
    ),
    ("--dbonly", &[&["--dbonly"], &["--dbon"]]),
    ("--config", &[&["--config", "/c"], &["--config=/c"]]),
    ("--nodeps", &[&["--nodeps"], &["--nod"]]),
    (
        "--sysroot",
        &[&["--sysroot", "/r"], &["--sysroot=/r"], &["--sysr", "/r"]],
    ),
    (
        "--gpgdir",
        &[&["--gpgdir", "/g"], &["--gpgdir=/g"], &["--gpg", "/g"]],
    ),
    ("--noscriptlet", &[&["--noscriptlet"], &["--nosc"]]),
    ("--asdeps", &[&["--asdeps"], &["--asd"]]),
    ("--asexplicit", &[&["--asexplicit"], &["--ase"]]),
    (
        "--assume-installed",
        &[&["--assume-installed", "glibc"], &["--assume=glibc"]],
    ),
    (
        "--disable-download-timeout",
        &[&["--disable-download-timeout"], &["--disable-d"]],
    ),
    ("--force", &[&["--force"]]),
    ("--ignore", &[&["--ignore", "glibc"], &["--ignore=glibc"]]),
    ("--arch", &[&["--arch", "any"]]),
    ("--debug", &[&["--debug"], &["--debug=3"]]),
    // The long spelling of what a stage allows as a letter.
    ("--sync", &[&["--sync"]]),
    ("--sysupgrade", &[&["--sysupgrade"]]),
    ("--downloadonly", &[&["--downloadonly"]]),
    ("--remove", &[&["--remove"]]),
    ("--recursive", &[&["--recursive"], &["--recu"]]),
    ("--print", &[&["--print"]]),
    // A removal never takes what needs its targets, nor more than they
    // need.
    ("--cascade", &[&["--cascade"], &["--casc"]]),
    ("--unneeded", &[&["--unneeded"]]),
    ("--nosave", &[&["--nosave"]]),
];

/// Options some stages allow, each by name, with the stages that do.
/// Their abbreviations are refused everywhere
/// (`no_abbreviation_of_an_allowed_option_passes`).
const ALLOWED_ONLY_IN: &[(&str, &[&str], &[Stage])] = &[
    // Only the download steps: no stage that changes the system.
    (
        "--ask",
        &["--ask=64"],
        &[
            Stage::Download,
            Stage::KeyringDownload,
            Stage::BuiltDepsDownload,
            Stage::BaseDownload,
            Stage::DepsDownload,
        ],
    ),
    (
        "--noconfirm",
        &["--noconfirm"],
        &[
            Stage::Download,
            Stage::KeyringDownload,
            Stage::BuiltDepsDownload,
            Stage::BaseDownload,
            Stage::DepsDownload,
        ],
    ),
    (
        "--dbpath",
        &["--dbpath", "/d"],
        &[
            Stage::Plan,
            Stage::Download,
            Stage::KeyringDownload,
            Stage::RootPlan,
            Stage::BuiltDepsDownload,
            Stage::CheckerPlan,
            Stage::BuiltPlan,
            Stage::BasePlan,
            Stage::BaseDownload,
            Stage::BaseCommit,
            Stage::DepsPlan,
            Stage::DepsDownload,
        ],
    ),
    (
        "--cachedir",
        &["--cachedir=/c"],
        &[
            Stage::KeyringDownload,
            Stage::BasePlan,
            Stage::BaseDownload,
            Stage::BaseCommit,
            Stage::DepsPlan,
            Stage::DepsDownload,
        ],
    ),
    // Only the base stages, and only as the base tree
    // (`aurbuild::tests`).
    (
        "--root",
        &["--root", "/r"],
        &[Stage::BasePlan, Stage::BaseDownload, Stage::BaseCommit],
    ),
    (
        "--logfile",
        &["--logfile", "/dev/null"],
        &[
            Stage::Plan,
            Stage::RootPlan,
            Stage::RemovePlan,
            Stage::RemoveTargetsPlan,
            Stage::CheckerPlan,
            Stage::BuiltPlan,
            Stage::BasePlan,
            Stage::DepsPlan,
        ],
    ),
    (
        "--noprogressbar",
        &["--noprogressbar"],
        &[
            Stage::Commit,
            Stage::KeyringInstall,
            Stage::RemoveCommit,
            Stage::RemoveTargetsCommit,
            Stage::BuiltInstall,
            Stage::BaseCommit,
        ],
    ),
    (
        "--print-format",
        &["--print-format=%n"],
        &[
            Stage::Plan,
            Stage::RootPlan,
            Stage::RemovePlan,
            Stage::RemoveTargetsPlan,
            Stage::CheckerPlan,
            Stage::BuiltPlan,
            Stage::BasePlan,
            Stage::DepsPlan,
        ],
    ),
    (
        "--needed",
        &["--needed"],
        &[
            Stage::Shown,
            Stage::Plan,
            Stage::Download,
            Stage::Commit,
            Stage::RootPlan,
            Stage::BuiltDepsDownload,
            Stage::BasePlan,
            Stage::BaseDownload,
            Stage::BaseCommit,
            Stage::DepsPlan,
            Stage::DepsDownload,
        ],
    ),
];

/// What the guard answers for `form` spelling the option `name`: not
/// allowed when it is the full name, abbreviated otherwise.
fn refused_spelling(stage: Stage, name: &str, form: &str) -> GuardError {
    let given = form.split('=').next().unwrap();
    if given == name {
        GuardError::NotAllowed(stage, name.to_string())
    } else {
        GuardError::Abbreviated {
            given: form.into(),
            meant: name.to_string(),
        }
    }
}

#[test]
fn options_no_stage_allows_are_refused_in_every_stage() {
    let (_scratch, copy) = fixture_copy("argv-never");
    for (stage, argv) in one_per_stage(&copy) {
        for (name, forms) in NEVER_ALLOWED {
            for form in *forms {
                assert_eq!(
                    check_argv(stage, &with_options(&argv, form)),
                    Err(refused_spelling(stage, name, form[0])),
                    "{stage:?} {form:?}"
                );
            }
        }
        // Spellings pacman itself would refuse are refused unread.
        for form in ["--disable-s", "--disable-sandbox=1", "--dbonly=1", "--conf"] {
            assert_eq!(
                check_argv(stage, &with_options(&argv, &[form])),
                Err(GuardError::UnknownOption(form.into())),
                "{stage:?} {form:?}"
            );
        }
    }
}

#[test]
fn options_are_refused_in_the_stages_that_do_not_allow_them() {
    let (_scratch, copy) = fixture_copy("argv-elsewhere");
    for (stage, argv) in one_per_stage(&copy) {
        for (name, form, allowed_in) in ALLOWED_ONLY_IN {
            let got = check_argv(stage, &with_options(&argv, form));
            if allowed_in.contains(&stage) {
                // Allowed once: given twice, it is repeated.
                assert_eq!(
                    got,
                    Err(GuardError::Repeated(stage, name.to_string())),
                    "{stage:?} {form:?}"
                );
            } else {
                assert_eq!(
                    got,
                    Err(GuardError::NotAllowed(stage, name.to_string())),
                    "{stage:?} {form:?}"
                );
            }
        }
    }
}

/// What getopt_long would read as one of a stage's own options, spelled
/// short, is refused in that stage: every proper prefix of at least three
/// letters of every long option the stage allows, in place of the full
/// name in the builder's argv (where pacman would run it as built), with
/// the value glued on after `=`, and added to the argv. A prefix of that
/// option alone is refused as abbreviated, naming it; a prefix other
/// options share stays unknown.
#[test]
fn no_abbreviation_of_an_allowed_option_passes() {
    let (_scratch, copy) = fixture_copy("argv-abbreviated");
    let mut abbreviated = 0;
    for (stage, argv) in one_per_stage(&copy) {
        let parts = argv.as_slice();
        for entry in stage.allowed() {
            let Spelling::Long(name) = entry.spelling else {
                continue;
            };
            let full = format!("--{name}");
            let at = parts.iter().position(|p| p == full.as_str()).unwrap();
            let value =
                (entry.value != Value::None).then(|| parts[at + 1].to_str().unwrap().to_string());
            for len in 3..name.len() {
                let prefix = &name[..len];
                if LONG_OPTIONS.iter().any(|(other, _)| *other == prefix) {
                    // A name of its own (`--print`): that option, refused by
                    // name where not allowed (the exhaustive test).
                    continue;
                }
                let given = format!("--{prefix}");
                let unique = LONG_OPTIONS
                    .iter()
                    .filter(|(other, _)| other.starts_with(prefix))
                    .count()
                    == 1;
                abbreviated += usize::from(unique);
                let refused = |form: &str| {
                    Err(if unique {
                        GuardError::Abbreviated {
                            given: form.into(),
                            meant: full.clone(),
                        }
                    } else {
                        GuardError::UnknownOption(form.into())
                    })
                };
                let mut replaced = parts.to_vec();
                replaced[at] = OsString::from(&given);
                assert_eq!(
                    check_argv(stage, &replaced),
                    refused(&given),
                    "{stage:?} {replaced:?}"
                );
                let mut extra = vec![given.as_str()];
                if let Some(value) = &value {
                    let inline = format!("{given}={value}");
                    let mut glued = parts.to_vec();
                    glued.splice(at..at + 2, [OsString::from(&inline)]);
                    assert_eq!(
                        check_argv(stage, &glued),
                        refused(&inline),
                        "{stage:?} {glued:?}"
                    );
                    extra.push(value);
                }
                let added = with_options(&argv, &extra);
                assert_eq!(
                    check_argv(stage, &added),
                    refused(&given),
                    "{stage:?} {added:?}"
                );
            }
        }
    }
    assert!(abbreviated > 0);
}

/// Short letters, alone or hidden in the stage's own cluster, with or
/// without a value glued on.
#[test]
fn short_options_are_refused_bundled_or_alone() {
    let (_scratch, copy) = fixture_copy("argv-short");
    for (stage, argv) in one_per_stage(&copy) {
        let allowed = spellings(stage);
        for (name, tail) in [
            // `--nodeps` for `-S` and `-U` (`-dd` skips version checks too).
            ("-d", "d"),
            ("-d", "dd"),
            // `--root`, `--dbpath`, value glued on or none.
            ("-r", "r/r"),
            ("-r", "r"),
            ("-b", "b/d"),
            // `--clean`, `--print`, `--info`, `--quiet`, `--verbose`.
            ("-c", "c"),
            ("-i", "i"),
            ("-q", "q"),
            ("-v", "v"),
            // Another operation folded into the cluster.
            ("-R", "R"),
            ("-Q", "Q"),
            ("-D", "D"),
        ] {
            if allowed.contains(&name.to_string()) {
                // `-R` is the removal stages' own operation.
                continue;
            }
            let mut parts = bundled(&argv, tail);
            if tail == "r" {
                // `-r` last in its cluster takes the next argument.
                let at = parts.iter().position(|p| p == "--").unwrap();
                parts.insert(at, OsString::from("/r"));
            }
            // And as a cluster of its own (`-r` then takes the `--`).
            let alone = with_options(&argv, &[&format!("-{}", &tail[..1])]);
            for parts in [parts, alone] {
                assert_eq!(
                    check_argv(stage, &parts),
                    Err(GuardError::NotAllowed(stage, name.to_string())),
                    "{stage:?} {parts:?}"
                );
            }
        }
    }
}

/// Exhaustively, over pacman's whole table: whatever a stage does not
/// list is refused by name in it. Only a refresh may be refused earlier,
/// as a partial upgrade, in a stage without `-u`.
#[test]
fn every_pacman_option_outside_a_stage_is_refused_in_it() {
    let (_scratch, copy) = fixture_copy("argv-exhaustive");
    let mut options: Vec<(String, Vec<String>)> = LONG_OPTIONS
        .iter()
        .map(|(name, takes)| {
            let mut form = vec![format!("--{name}")];
            if *takes == Takes::Value {
                form.push("/x".to_string());
            }
            (format!("--{name}"), form)
        })
        .collect();
    options.extend(
        SHORT_FLAGS
            .iter()
            .map(|l| (format!("-{}", *l as char), vec![format!("-{}", *l as char)])),
    );
    options.extend(SHORT_VALUES.iter().map(|l| {
        (
            format!("-{}", *l as char),
            vec![format!("-{}/x", *l as char)],
        )
    }));
    for (stage, argv) in one_per_stage(&copy) {
        let allowed = spellings(stage);
        for (name, form) in options.iter().filter(|(n, _)| !allowed.contains(n)) {
            let form: Vec<&str> = form.iter().map(String::as_str).collect();
            let got = check_argv(stage, &with_options(&argv, &form));
            let refresh = name == "-y" || name == "--refresh";
            assert!(
                got == Err(GuardError::NotAllowed(stage, name.clone()))
                    || (refresh && got == Err(GuardError::PartialUpgrade)),
                "{stage:?} {form:?} {got:?}"
            );
        }
    }
}

/// The value of an allowed option is read as its value, never as an
/// option, and must be the stage's.
#[test]
fn allowed_options_carry_the_stages_values_only() {
    let download = |dbpath: &[&str]| {
        let mut parts = vec!["/usr/bin/pacman"];
        parts.extend_from_slice(dbpath);
        parts.extend_from_slice(&[
            "-Syuw",
            "--needed",
            "--noconfirm",
            "--ask",
            "64",
            "--",
            "extra/a",
        ]);
        check_argv(Stage::Download, &os(&parts))
    };
    let db = "/run/hyprnux-store/00112233445566778899aabbccddeeff/db";
    let glued_db = format!("--dbpath={db}");
    assert_eq!(download(&["--dbpath", db]), Ok(()));
    assert_eq!(download(&[&glued_db]), Ok(()));
    // Only by its full name.
    assert_eq!(
        download(&["--dbp", db]),
        Err(GuardError::Abbreviated {
            given: "--dbp".into(),
            meant: "--dbpath".into()
        })
    );
    let wrong = |value: &str| {
        Err(GuardError::WrongValue(
            Stage::Download,
            "--dbpath".into(),
            value.into(),
        ))
    };
    // Taken as the value whatever it looks like, then refused as one.
    assert_eq!(download(&["--dbpath", "-w"]), wrong("-w"));
    assert_eq!(download(&["--dbpath", "--"]), wrong("--"));
    assert_eq!(download(&["--dbpath", "--overwrite"]), wrong("--overwrite"));
    assert_eq!(download(&["--dbpath", "relative/db"]), wrong("relative/db"));
    // Absolute is not enough: only the transaction's own folder.
    assert_eq!(download(&["--dbpath", "/d"]), wrong("/d"));
    assert_eq!(download(&["--dbpath="]), wrong(""));
    // Missing its value, `--dbpath` swallows the next option.
    assert_eq!(
        check_argv(
            Stage::Download,
            &os(&["/usr/bin/pacman", "--dbpath", "-Syuw", "--needed"])
        ),
        Err(GuardError::WrongValue(
            Stage::Download,
            "--dbpath".into(),
            "-Syuw".into()
        ))
    );
    // Fixed values, in either spelling.
    let (_scratch, copy) = fixture_copy("argv-values");
    let plan = copy.plan_query(pkgs(&["extra/a"])).argv();
    let replace = |argv: &Argv, option: &str, value: &str| {
        let mut parts = argv.as_slice().to_vec();
        let at = parts.iter().position(|p| p == option).unwrap();
        parts[at + 1] = OsString::from(value);
        parts
    };
    for (argv, stage, option, value) in [
        (&plan, Stage::Plan, "--logfile", "/var/log/pacman.log"),
        (&plan, Stage::Plan, "--print-format", "%n"),
        (
            &SyncInstall::new(vec![]).download_step(&helper_db()),
            Stage::Download,
            "--ask",
            "65",
        ),
        (
            &keyring_update().download_step(),
            Stage::KeyringDownload,
            "--ask",
            "0",
        ),
        (
            &keyring_update().download_step(),
            Stage::KeyringDownload,
            "--cachedir",
            "cache",
        ),
    ] {
        assert_eq!(
            check_argv(stage, &replace(argv, option, value)),
            Err(GuardError::WrongValue(stage, option.into(), value.into())),
            "{option} {value}"
        );
    }
    let mut glued = SyncInstall::new(vec![])
        .download_step(&helper_db())
        .as_slice()
        .to_vec();
    let at = glued.iter().position(|p| p == "--ask").unwrap();
    glued.splice(at..at + 2, [OsString::from("--ask=64")]);
    assert_eq!(check_argv(Stage::Download, &glued), Ok(()));
    glued[at] = OsString::from("--ask=65");
    assert_eq!(
        check_argv(Stage::Download, &glued),
        Err(GuardError::WrongValue(
            Stage::Download,
            "--ask".into(),
            "65".into()
        ))
    );
}

/// Each option once, and all of them: a download step without `-w`
/// would install.
#[test]
fn a_stage_is_all_its_options_each_once() {
    let pacman = |stage: Stage, parts: &[&str]| {
        let mut all = vec!["/usr/bin/pacman"];
        all.extend_from_slice(parts);
        check_argv(stage, &os(&all))
    };
    let db = "/run/hyprnux-store/00112233445566778899aabbccddeeff/db";
    let tail = ["--needed", "--noconfirm", "--ask", "64", "--", "extra/a"];
    let download = |cluster: &str| {
        let mut parts = vec!["--dbpath", db, cluster];
        parts.extend_from_slice(&tail);
        pacman(Stage::Download, &parts)
    };
    assert_eq!(download("-Syuw"), Ok(()));
    assert_eq!(download("-wuyS"), Ok(()));
    assert_eq!(
        download("-Syu"),
        Err(GuardError::MissingOption(Stage::Download, "-w".into()))
    );
    assert_eq!(
        download("-Syyuw"),
        Err(GuardError::Repeated(Stage::Download, "-y".into()))
    );
    // Split clusters read the same.
    assert_eq!(
        pacman(Stage::Commit, &["--noprogressbar", "-S", "-u", "--needed"]),
        Ok(())
    );
    assert_eq!(
        pacman(Stage::Commit, &["-Su", "--needed"]),
        Err(GuardError::MissingOption(
            Stage::Commit,
            "--noprogressbar".into()
        ))
    );
    assert_eq!(
        pacman(Stage::Commit, &["--noprogressbar", "-Su", "-u", "--needed"]),
        Err(GuardError::Repeated(Stage::Commit, "-u".into()))
    );
    assert_eq!(
        pacman(
            Stage::Commit,
            &["--noprogressbar", "--noprogressbar", "-Su", "--needed"]
        ),
        Err(GuardError::Repeated(
            Stage::Commit,
            "--noprogressbar".into()
        ))
    );
    // The refresh rule still comes first.
    assert_eq!(
        pacman(
            Stage::KeyringDownload,
            &[
                "--dbpath",
                db,
                "--cachedir",
                "/run/hyprnux-store/00112233445566778899aabbccddeeff/cache",
                "-Syw",
                "--noconfirm",
                "--ask",
                "64"
            ]
        ),
        Err(GuardError::PartialUpgrade)
    );
}

/// Targets come only after `--`, and none can be read as an option or
/// as pacman's "targets from stdin".
#[test]
fn operands_cannot_pass_for_options() {
    let commit = |parts: &[&str]| {
        let mut all = vec!["/usr/bin/pacman", "--noprogressbar", "-Su", "--needed"];
        all.extend_from_slice(parts);
        check_argv(Stage::Commit, &os(&all))
    };
    assert_eq!(commit(&[]), Ok(()));
    assert_eq!(commit(&["--"]), Ok(()));
    assert_eq!(commit(&["--", "extra/a", "b"]), Ok(()));
    // Before `--`, getopt would take it as a target.
    for stray in ["extra/a", "-", ""] {
        assert_eq!(
            commit(&[stray, "--", "extra/b"]),
            Err(GuardError::StrayOperand(stray.into())),
            "{stray:?}"
        );
    }
    // After it, pacman takes anything as a target: `-` reads targets
    // from stdin, the rest would be a package named like an option.
    for bad in ["-", "--", "-Syu", "--overwrite=/*", "-d", ""] {
        assert_eq!(
            commit(&["--", "extra/a", bad]),
            Err(GuardError::BadOperand(bad.into())),
            "{bad:?}"
        );
    }
}

#[test]
fn display_quotes_each_argument_for_reading() {
    let argv = SyncInstall::new(pkgs(&["extra/vlc", "extra/libc++"])).argv();
    assert_eq!(
        argv.display_for_reading(),
        "/usr/bin/pacman -Syu --needed -- extra/vlc extra/libc++"
    );
    let (_scratch, copy) = fixture_copy("argv-display");
    let line = copy
        .plan_query(pkgs(&["extra/vlc"]))
        .argv()
        .display_for_reading();
    assert!(line.contains(" '%r/%n %v %s' "), "{line}");
    assert!(line.ends_with(" -- extra/vlc"), "{line}");
}

#[test]
fn quoting_table() {
    let cases: &[(&str, &str)] = &[
        ("", "''"),
        ("plain", "plain"),
        ("-Syu", "-Syu"),
        ("a/b-c_d.e@f+g=h:i,j%k", "a/b-c_d.e@f+g=h:i,j%k"),
        ("a b", "'a b'"),
        ("it's", "'it'\\''s'"),
        ("$HOME", "'$HOME'"),
        ("a;b", "'a;b'"),
        ("*", "'*'"),
        ("~", "'~'"),
        ("caf\u{e9}", "'caf\u{e9}'"),
        ("a\nb", "$'a\\nb'"),
        ("a\tb", "$'a\\tb'"),
        ("a\u{1b}b", "$'a\\x1bb'"),
        // Invisible formatting characters are spelled out.
        ("a\u{202e}b", "$'a\\u202eb'"),
        ("a\u{200b}b", "$'a\\u200bb'"),
        ("a\u{85}b", "$'a\\u0085b'"),
        ("a\\b", "'a\\b'"),
    ];
    for (input, want) in cases {
        assert_eq!(quote_for_reading(OsStr::new(input)), *want, "{input:?}");
    }
    let raw = OsString::from_vec(vec![b'a', 0xff, b'\'', b'b']);
    assert_eq!(quote_for_reading(&raw), "$'a\\xff\\'b'");
}

/// The stages that change the system, per the design: the root stages that
/// are neither a download (`-w`) nor a print (`-p`).
#[test]
fn the_stages_that_change_the_system_are_the_commits_and_the_keyring_install() {
    let changing: Vec<Stage> = Stage::ALL
        .into_iter()
        .filter(|stage| stage.changes_system())
        .collect();
    assert_eq!(
        changing,
        [
            Stage::Commit,
            Stage::KeyringInstall,
            Stage::RemoveCommit,
            Stage::RemoveTargetsCommit,
            Stage::BuiltInstall,
            Stage::BaseCommit,
        ]
    );
    let root: Vec<Stage> = Stage::ALL
        .into_iter()
        .filter(|stage| stage.runs_as_root())
        .collect();
    assert_eq!(
        root,
        [
            Stage::Download,
            Stage::Commit,
            Stage::KeyringDownload,
            Stage::KeyringInstall,
            Stage::RootPlan,
            Stage::RemovePlan,
            Stage::RemoveCommit,
            Stage::RemoveTargetsPlan,
            Stage::RemoveTargetsCommit,
            Stage::BuiltDepsDownload,
            Stage::BuiltInstall,
            Stage::BuiltPlan,
            Stage::BasePlan,
            Stage::BaseDownload,
            Stage::BaseCommit,
            Stage::DepsPlan,
            Stage::DepsDownload,
        ]
    );
}

/// No stage that changes the system answers pacman's questions itself:
/// `--noconfirm` answers every one with its default, and `--ask` turns
/// `--noconfirm` on by itself (`src/pacman/pacman.c`, "noask is meant to be
/// non-interactive"). Not in the allow-list, not in what the builders emit,
/// and refused when added, in every spelling.
#[test]
fn no_stage_that_changes_the_system_takes_noconfirm_or_ask() {
    let (_scratch, copy) = fixture_copy("argv-changes-system");
    let answering = ["noconfirm", "ask"];
    for stage in Stage::ALL
        .into_iter()
        .filter(|stage| stage.changes_system())
    {
        for entry in stage.allowed() {
            if let Spelling::Long(name) = entry.spelling {
                assert!(!answering.contains(&name), "{stage:?} allows --{name}");
            }
        }
    }
    for (stage, argv) in production(&copy) {
        let line = display_for_reading(&argv);
        let options: Vec<String> = read_argv(argv.as_slice())
            .unwrap()
            .options
            .iter()
            .map(|option| option.spelling.to_string())
            .collect();
        let answers = options
            .iter()
            .any(|option| option == "--noconfirm" || option == "--ask");
        if !stage.changes_system() {
            // Only the download steps answer, and they install nothing.
            let downloads = matches!(
                stage,
                Stage::Download
                    | Stage::KeyringDownload
                    | Stage::BuiltDepsDownload
                    | Stage::BaseDownload
                    | Stage::DepsDownload
            );
            assert_eq!(answers, downloads, "{stage:?}: {line}");
            continue;
        }
        assert!(!answers, "{stage:?}: {line}");
        for form in [
            &["--noconfirm"][..],
            &["--noconf"],
            &["--ask", "64"],
            &["--ask=64"],
            &["--ask", "0"],
            &["--noconfi"],
        ] {
            let name = if form[0].starts_with("--noc") {
                "--noconfirm"
            } else {
                "--ask"
            };
            assert_eq!(
                check_argv(stage, &with_options(&argv, form)),
                Err(refused_spelling(stage, name, form[0])),
                "{stage:?} {form:?}"
            );
        }
    }
}

const OTHER_ID: &str = "ffeeddccbbaa99887766554433221100";

/// The keyring download with its two helper paths replaced.
fn keyring_download_with(db: &str, cache: &str) -> Result<(), GuardError> {
    check_argv(
        Stage::KeyringDownload,
        &os(&[
            "/usr/bin/pacman",
            "--dbpath",
            db,
            "--cachedir",
            cache,
            "-Sw",
            "--noconfirm",
            "--ask",
            "64",
            "--",
            "core/archlinux-keyring",
        ]),
    )
}

/// `--dbpath` and `--cachedir` of a root stage are exactly
/// `/run/hyprnux-store/<id>/db` and `/run/hyprnux-store/<id>/cache`, with
/// one `<id>` for the whole argv, and nothing else names a folder.
#[test]
fn a_root_path_is_exactly_the_transaction_folder() {
    let db = format!("/run/hyprnux-store/{TEST_ID}/db");
    let cache = format!("/run/hyprnux-store/{TEST_ID}/cache");
    assert_eq!(keyring_download_with(&db, &cache), Ok(()));
    let wrong = |option: &str, value: &str| {
        Err(GuardError::WrongValue(
            Stage::KeyringDownload,
            option.into(),
            value.into(),
        ))
    };
    let long = "a".repeat(crate::ident::TRANSACTION_ID_MAX + 1);
    for bad in [
        // Another prefix, or the prefix as a longer name.
        format!("/run/hyprnux-storeX/{TEST_ID}/db"),
        format!("/var/lib/pacman/{TEST_ID}/db"),
        format!("/tmp/hyprnux-store/{TEST_ID}/db"),
        format!("/run/user/1000/hyprnux-store/{TEST_ID}/db"),
        "/var/lib/pacman".to_string(),
        // The other folder, or none.
        format!("/run/hyprnux-store/{TEST_ID}/cache"),
        format!("/run/hyprnux-store/{TEST_ID}"),
        format!("/run/hyprnux-store/{TEST_ID}/dbx"),
        // `..` and `.`, anywhere.
        format!("/run/hyprnux-store/{TEST_ID}/../{TEST_ID}/db"),
        format!("/run/hyprnux-store/../hyprnux-store/{TEST_ID}/db"),
        format!("/run/hyprnux-store/{TEST_ID}/db/.."),
        format!("/run/hyprnux-store/{TEST_ID}/./db"),
        format!("/run/hyprnux-store/./{TEST_ID}/db"),
        // A trailing slash, a double slash.
        format!("/run/hyprnux-store/{TEST_ID}/db/"),
        format!("/run/hyprnux-store//{TEST_ID}/db"),
        format!("/run/hyprnux-store/{TEST_ID}//db"),
        format!("//run/hyprnux-store/{TEST_ID}/db"),
        // Relative.
        format!("run/hyprnux-store/{TEST_ID}/db"),
        format!("hyprnux-store/{TEST_ID}/db"),
        "db".to_string(),
        // An empty id, an id that is not one.
        "/run/hyprnux-store//db".to_string(),
        "/run/hyprnux-store/db".to_string(),
        format!("/run/hyprnux-store/{}/db", TEST_ID.to_uppercase()),
        "/run/hyprnux-store/0011/db".to_string(),
        format!("/run/hyprnux-store/{long}/db"),
        "/run/hyprnux-store/0011223344556677zz/db".to_string(),
        format!("/run/hyprnux-store/{TEST_ID} /db"),
        String::new(),
    ] {
        assert_eq!(
            keyring_download_with(&bad, &cache),
            wrong("--dbpath", &bad),
            "{bad:?}"
        );
        let as_cache = bad.replace("/db", "/cache");
        if as_cache != cache {
            assert_eq!(
                keyring_download_with(&db, &as_cache),
                wrong("--cachedir", &as_cache),
                "{as_cache:?}"
            );
        }
    }
    // Two valid ids, one per path: refused whichever comes first.
    let other_cache = format!("/run/hyprnux-store/{OTHER_ID}/cache");
    assert_eq!(
        keyring_download_with(&db, &other_cache),
        Err(GuardError::ForeignTransaction(
            Stage::KeyringDownload,
            other_cache.clone().into()
        ))
    );
    let other_db = format!("/run/hyprnux-store/{OTHER_ID}/db");
    assert_eq!(
        keyring_download_with(&other_db, &cache),
        Err(GuardError::ForeignTransaction(
            Stage::KeyringDownload,
            cache.clone().into()
        ))
    );
    // The download step takes the same path rule.
    let download = SyncInstall::new(pkgs(&["extra/a"])).download_step(&helper_db());
    let mut parts = download.as_slice().to_vec();
    parts[2] = OsString::from(format!("/run/hyprnux-store/{TEST_ID}/db/"));
    assert!(matches!(
        check_argv(Stage::Download, &parts),
        Err(GuardError::WrongValue(Stage::Download, _, _))
    ));
}

/// The keyring install with `operands` after its `--`.
fn keyring_install_with(operands: &[&str]) -> Result<(), GuardError> {
    let mut parts = vec!["/usr/bin/pacman", "--noprogressbar", "-U", "--"];
    parts.extend_from_slice(operands);
    check_argv(Stage::KeyringInstall, &os(&parts))
}

/// The keyring install takes one operand, a plain package file name in a
/// transaction's own cache.
#[test]
fn the_keyring_install_takes_one_file_of_the_transaction_cache() {
    let file = format!("/run/hyprnux-store/{TEST_ID}/cache/{}", keyring_file());
    assert_eq!(keyring_install_with(&[&file]), Ok(()));
    assert_eq!(Stage::KeyringInstall.operands(), Operands::HelperCacheFile);
    let name = keyring_file().to_string();
    for bad in [
        // URLs: pacman -U downloads them.
        format!("https://mirror.example/{name}"),
        format!("file:///run/hyprnux-store/{TEST_ID}/cache/{name}"),
        format!("ftp://mirror.example/{name}"),
        // Outside the transaction's cache.
        format!("/var/cache/pacman/pkg/{name}"),
        format!("/run/hyprnux-store/{TEST_ID}/db/{name}"),
        format!("/run/hyprnux-store/{TEST_ID}/{name}"),
        format!("/home/user/{name}"),
        name.clone(),
        format!("./{name}"),
        // `..`, `.`, double and trailing slashes.
        format!("/run/hyprnux-store/{TEST_ID}/cache/../cache/{name}"),
        format!("/run/hyprnux-store/{TEST_ID}/cache/./{name}"),
        format!("/run/hyprnux-store/{TEST_ID}/cache//{name}"),
        format!("/run/hyprnux-store/{TEST_ID}/cache/{name}/"),
        format!("/run/hyprnux-store/{TEST_ID}/cache/"),
        format!("/run/hyprnux-store/{TEST_ID}/cache"),
        // Not a package file, an invalid or empty id.
        format!("/run/hyprnux-store/{TEST_ID}/cache/archlinux-keyring.sig"),
        format!("/run/hyprnux-store/{TEST_ID}/cache/.."),
        format!("/run/hyprnux-store//cache/{name}"),
        format!("/run/hyprnux-store/XYZ/cache/{name}"),
        // A repo/name, as the sync stages take.
        "core/archlinux-keyring".to_string(),
    ] {
        assert_eq!(
            keyring_install_with(&[&bad]),
            Err(GuardError::BadOperand(bad.clone().into())),
            "{bad:?}"
        );
    }
    // A leading `-` and an empty operand are refused before their kind.
    for bad in ["-", "-U", "--", ""] {
        assert_eq!(
            keyring_install_with(&[bad]),
            Err(GuardError::BadOperand(bad.into())),
            "{bad:?}"
        );
    }
    // Exactly one.
    assert_eq!(
        keyring_install_with(&[]),
        Err(GuardError::OperandCount(Stage::KeyringInstall, 0))
    );
    let other = format!("/run/hyprnux-store/{OTHER_ID}/cache/{name}");
    assert_eq!(
        keyring_install_with(&[&file, &file]),
        Err(GuardError::OperandCount(Stage::KeyringInstall, 2))
    );
    assert_eq!(
        keyring_install_with(&[&file, &other]),
        Err(GuardError::OperandCount(Stage::KeyringInstall, 2))
    );
}

/// The keyring download names Arch's keyring, and only it.
#[test]
fn the_keyring_download_takes_only_arch_s_keyring() {
    let db = format!("/run/hyprnux-store/{TEST_ID}/db");
    let cache = format!("/run/hyprnux-store/{TEST_ID}/cache");
    let with = |operands: &[&str]| {
        let mut parts = vec![
            "/usr/bin/pacman",
            "--dbpath",
            &db,
            "--cachedir",
            &cache,
            "-Sw",
            "--noconfirm",
            "--ask",
            "64",
            "--",
        ];
        parts.extend_from_slice(operands);
        check_argv(Stage::KeyringDownload, &os(&parts))
    };
    assert_eq!(with(&["core/archlinux-keyring"]), Ok(()));
    for bad in [
        "archlinux-keyring",
        "extra/archlinux-keyring",
        "core/archlinux-keyring-x",
        "core/sudo",
        "core//archlinux-keyring",
    ] {
        assert_eq!(
            with(&[bad]),
            Err(GuardError::BadOperand(bad.into())),
            "{bad:?}"
        );
    }
    assert_eq!(
        with(&[]),
        Err(GuardError::OperandCount(Stage::KeyringDownload, 0))
    );
    assert_eq!(
        with(&["core/archlinux-keyring", "core/archlinux-keyring"]),
        Err(GuardError::OperandCount(Stage::KeyringDownload, 2))
    );
}

/// The `-S` stages take `[repo/]name` operands with pacman's name grammar:
/// never a URL, a path, an empty part or a second slash.
#[test]
fn a_sync_target_is_a_repo_and_name_only() {
    let (_scratch, copy) = fixture_copy("argv-targets");
    let mut sync_stages = 0;
    for (stage, argv) in one_per_stage(&copy) {
        if stage.operands() != Operands::Targets {
            continue;
        }
        sync_stages += 1;
        let with = |operand: &str| {
            let mut parts = argv.as_slice().to_vec();
            let at = parts.iter().position(|p| p == "--").unwrap();
            parts.truncate(at + 1);
            parts.push(OsString::from(operand));
            check_argv(stage, &parts)
        };
        for good in [
            "extra/vlc",
            "vlc",
            "core/libc++",
            "a.b_c@d+e-f",
            "my-repo/x",
        ] {
            assert_eq!(with(good), Ok(()), "{stage:?} {good:?}");
        }
        for bad in [
            "https://mirror.example/a-1-1-x86_64.pkg.tar.zst",
            "file:///var/cache/pacman/pkg/a-1-1-x86_64.pkg.tar.zst",
            "http://x",
            "extra/https://x",
            "/var/cache/pacman/pkg/a-1-1-x86_64.pkg.tar.zst",
            "/extra/a",
            "./a",
            "../a",
            "extra/../a",
            "extra/a/",
            "-a",
            "-",
            "/a",
            "a/",
            "/",
            "a//b",
            "extra/a/b",
            "extra//a",
            ".a",
            "a b",
            "a\nb",
            "extra/a:b",
            "",
        ] {
            assert_eq!(
                with(bad),
                Err(GuardError::BadOperand(bad.into())),
                "{stage:?} {bad:?}"
            );
        }
    }
    assert_eq!(sync_stages, 5);
}

/// The root plan and the commit skip the same targets: an installed
/// target the plan listed and the commit skipped (or the reverse) would
/// make the commit's transcript differ from the plan and refuse a valid
/// install. The download skips them too.
#[test]
fn the_root_plan_download_and_commit_all_skip_installed_targets() {
    let own = test_id();
    for targets in [&[][..], &["extra/vlc", "gimp"][..]] {
        let sync = RootSync::new(root_targets(targets));
        for (stage, argv) in [
            ("plan", sync.plan_step(&own)),
            ("download", sync.download_step(&own)),
            ("commit", sync.commit_step(&own)),
        ] {
            let parts = strings(&argv);
            let options = &parts[..parts.iter().position(|a| a == "--").unwrap_or(parts.len())];
            assert_eq!(
                options.iter().filter(|a| *a == "--needed").count(),
                1,
                "{stage} {targets:?}: {parts:?}"
            );
        }
    }
}

#[test]
fn the_root_helpers_own_steps_are_the_documented_commands() {
    let own = test_id();
    let db = "/run/hyprnux-store/00112233445566778899aabbccddeeff/db";
    let sync = RootSync::new(root_targets(&["extra/vlc", "gimp"]));
    assert_eq!(
        strings(&sync.plan_step(&own)),
        [
            "/usr/bin/pacman",
            "--dbpath",
            db,
            "--logfile",
            "/dev/null",
            "-Sup",
            "--needed",
            "--print-format",
            "%r/%n %v",
            "--",
            "extra/vlc",
            "gimp"
        ]
    );
    assert_eq!(
        strings(&sync.download_step(&own)),
        [
            "/usr/bin/pacman",
            "--dbpath",
            db,
            "-Syuw",
            "--needed",
            "--noconfirm",
            "--ask",
            "64",
            "--",
            "extra/vlc",
            "gimp"
        ]
    );
    assert_eq!(
        strings(&sync.commit_step(&own)),
        [
            "/usr/bin/pacman",
            "--noprogressbar",
            "-Su",
            "--needed",
            "--",
            "extra/vlc",
            "gimp"
        ]
    );
    // The system update: no target, so no `--`.
    let update = RootSync::new(Vec::new());
    assert_eq!(
        strings(&update.commit_step(&own)),
        ["/usr/bin/pacman", "--noprogressbar", "-Su", "--needed"]
    );
    let remove = RootRemove::new(
        vec!["vlc".parse().unwrap(), "gimp".parse().unwrap()],
        RemoveMode::WithOrphans,
    );
    assert_eq!(
        strings(&remove.plan_step(&own)),
        [
            "/usr/bin/pacman",
            "--logfile",
            "/dev/null",
            "-Rsp",
            "--print-format",
            "%n",
            "--",
            "vlc",
            "gimp"
        ]
    );
    assert_eq!(
        strings(&remove.commit_step(&own)),
        [
            "/usr/bin/pacman",
            "--noprogressbar",
            "-Rs",
            "--",
            "vlc",
            "gimp"
        ]
    );
}

/// A removal of the targets alone, as root and as the app plans it: the
/// `-Rs` forms without `-s`, every other option the same.
#[test]
fn the_targets_alone_are_the_removal_without_s() {
    let own = test_id();
    let names = vec!["vlc".parse().unwrap(), "gimp".parse().unwrap()];
    let root = RootRemove::new(names.clone(), RemoveMode::TargetsOnly);
    let app = PackageRemove::new(names, RemoveMode::TargetsOnly);
    let plan = [
        "/usr/bin/pacman",
        "--logfile",
        "/dev/null",
        "-Rp",
        "--print-format",
        "%n",
        "--",
        "vlc",
        "gimp",
    ];
    let commit = [
        "/usr/bin/pacman",
        "--noprogressbar",
        "-R",
        "--",
        "vlc",
        "gimp",
    ];
    assert_eq!(strings(&root.plan_step(&own)), plan);
    assert_eq!(strings(&root.commit_step(&own)), commit);
    assert_eq!(strings(&app.plan_step()), plan);
    assert_eq!(strings(&app.commit_step()), commit);
    assert_eq!(
        (root.plan_stage(), root.commit_stage(), app.preview_stage()),
        (
            Stage::RemoveTargetsPlan,
            Stage::RemoveTargetsCommit,
            Stage::RemoveTargetsPreview
        )
    );
    assert!(!Stage::RemoveTargetsPlan.changes_system());
    assert!(Stage::RemoveTargetsCommit.changes_system());
    // Each stage takes its own form only.
    let with_orphans = RootRemove::new(vec!["vlc".parse().unwrap()], RemoveMode::WithOrphans);
    let alone = RootRemove::new(vec!["vlc".parse().unwrap()], RemoveMode::TargetsOnly);
    for (stage, argv) in [
        (Stage::RemoveTargetsPlan, with_orphans.plan_step(&own)),
        (Stage::RemoveTargetsCommit, with_orphans.commit_step(&own)),
        (Stage::RemovePlan, alone.plan_step(&own)),
        (Stage::RemoveCommit, alone.commit_step(&own)),
    ] {
        assert!(check_argv(stage, argv.as_slice()).is_err(), "{stage:?}");
    }
}

/// Neither form of the targets alone takes what skips the dependency
/// checks (`-d`), removes what needs the targets (`-c`), keeps no backup
/// (`-n`) or takes more than the targets (`-s`, `-u`): bundled, alone or
/// long.
#[test]
fn the_targets_alone_refuse_every_other_removal_option() {
    let own = test_id();
    let (_scratch, copy) = fixture_copy("argv-targets-alone");
    let names = vec!["vlc".parse().unwrap()];
    let root = RootRemove::new(names.clone(), RemoveMode::TargetsOnly);
    let app = PackageRemove::new(names, RemoveMode::TargetsOnly);
    for (stage, argv) in [
        (Stage::RemoveTargetsPlan, root.plan_step(&own)),
        (Stage::RemoveTargetsCommit, root.commit_step(&own)),
        (Stage::RemoveTargetsPreview, copy.remove_query(&app).argv()),
    ] {
        assert_eq!(check_argv(stage, argv.as_slice()), Ok(()), "{stage:?}");
        for tail in ["d", "dd", "c", "n", "u", "s", "ss"] {
            assert!(
                check_argv(stage, &bundled(&argv, tail)).is_err(),
                "{stage:?} {tail}"
            );
            let alone = with_options(&argv, &[&format!("-{tail}")]);
            assert!(check_argv(stage, &alone).is_err(), "{stage:?} -{tail}");
        }
        for long in [
            "--nodeps",
            "--cascade",
            "--nosave",
            "--unneeded",
            "--recursive",
        ] {
            assert!(
                check_argv(stage, &with_options(&argv, &[long])).is_err(),
                "{stage:?} {long}"
            );
        }
    }
}

/// The helper's rebuilt install downloads and commits exactly what the
/// app's planned one does, for the same operand text.
#[test]
fn the_rebuilt_install_runs_what_the_planned_one_does() {
    let own = test_id();
    let mut planned = pkgs(&["extra/a"]);
    planned.extend(bare(&["b"]));
    let app = SyncInstall::new(planned);
    let helper = RootSync::new(root_targets(&["extra/a", "b"]));
    assert_eq!(app.download_step(&helper_db()), helper.download_step(&own));
    assert_eq!(app.commit_step(), helper.commit_step(&own));
    let none = SyncInstall::new(Vec::new());
    let update = RootSync::new(Vec::new());
    assert_eq!(none.download_step(&helper_db()), update.download_step(&own));
    assert_eq!(none.commit_step(), update.commit_step(&own));
}

#[test]
fn a_root_target_is_the_same_package_with_or_without_its_repository() {
    let targets = root_targets(&["extra/vlc", "vlc", "core/vlc"]);
    assert!(targets.iter().all(|t| t.name().as_str() == "vlc"));
    assert_eq!(
        targets.iter().map(RootTarget::to_arg).collect::<Vec<_>>(),
        ["extra/vlc", "vlc", "core/vlc"]
    );
}

/// `check_argv_for` takes the helper's own id: a helper path that names
/// any other transaction is refused, alone or beside its own.
#[test]
fn a_root_argv_names_the_helpers_own_transaction_only() {
    let own = test_id();
    let other: TransactionId = OTHER_ID.parse().unwrap();
    let path = |id: &str, folder: &str| format!("/run/hyprnux-store/{id}/{folder}");
    let download = |db: &str| {
        os(&[
            "/usr/bin/pacman",
            "--dbpath",
            db,
            "-Syuw",
            "--needed",
            "--noconfirm",
            "--ask",
            "64",
            "--",
            "extra/vlc",
        ])
    };
    let mine = download(&path(TEST_ID, "db"));
    let foreign = download(&path(OTHER_ID, "db"));
    assert_eq!(check_argv_for(Stage::Download, &mine, &own), Ok(()));
    // Alone, the foreign path is a valid argv of its own transaction.
    assert_eq!(check_argv(Stage::Download, &foreign), Ok(()));
    assert_eq!(check_argv_for(Stage::Download, &foreign, &other), Ok(()));
    assert_eq!(
        check_argv_for(Stage::Download, &foreign, &own),
        Err(GuardError::ForeignTransaction(
            Stage::Download,
            path(OTHER_ID, "db").into()
        ))
    );
    let keyring = |db: &str, cache: &str| {
        os(&[
            "/usr/bin/pacman",
            "--dbpath",
            db,
            "--cachedir",
            cache,
            "-Sw",
            "--noconfirm",
            "--ask",
            "64",
            "--",
            "core/archlinux-keyring",
        ])
    };
    let mixed = [
        keyring(&path(TEST_ID, "db"), &path(OTHER_ID, "cache")),
        keyring(&path(OTHER_ID, "db"), &path(TEST_ID, "cache")),
        keyring(&path(OTHER_ID, "db"), &path(OTHER_ID, "cache")),
    ];
    for parts in &mixed {
        assert!(
            matches!(
                check_argv_for(Stage::KeyringDownload, parts, &own),
                Err(GuardError::ForeignTransaction(Stage::KeyringDownload, _))
            ),
            "{parts:?}"
        );
    }
    assert_eq!(
        check_argv_for(
            Stage::KeyringDownload,
            &keyring(&path(TEST_ID, "db"), &path(TEST_ID, "cache")),
            &own
        ),
        Ok(())
    );
    let file = format!("{}/{}", path(OTHER_ID, "cache"), keyring_file());
    let install = os(&["/usr/bin/pacman", "--noprogressbar", "-U", "--", &file]);
    assert_eq!(check_argv(Stage::KeyringInstall, &install), Ok(()));
    assert!(matches!(
        check_argv_for(Stage::KeyringInstall, &install, &own),
        Err(GuardError::ForeignTransaction(Stage::KeyringInstall, _))
    ));
    let plan = RootSync::new(root_targets(&["extra/vlc"])).plan_step(&own);
    assert_eq!(
        check_argv_for(Stage::RootPlan, plan.as_slice(), &own),
        Ok(())
    );
    assert!(matches!(
        check_argv_for(Stage::RootPlan, plan.as_slice(), &other),
        Err(GuardError::ForeignTransaction(Stage::RootPlan, _))
    ));
}

/// Every argv the helper builds passes `check_argv_for` with its own id,
/// and only its own.
#[test]
fn every_root_builder_names_its_own_transaction() {
    let (_scratch, copy) = fixture_copy("argv-own-id");
    let other: TransactionId = OTHER_ID.parse().unwrap();
    let mut with_path = 0;
    for (stage, argv) in production(&copy) {
        let line = display_for_reading(&argv);
        if !stage.runs_as_root() {
            assert_eq!(
                check_argv_for(stage, argv.as_slice(), &test_id()),
                Err(GuardError::NotRoot(stage)),
                "{line}"
            );
            continue;
        }
        assert_eq!(
            check_argv_for(stage, argv.as_slice(), &test_id()),
            Ok(()),
            "{line}"
        );
        if line.contains("/run/hyprnux-store/") {
            with_path += 1;
            assert!(
                check_argv_for(stage, argv.as_slice(), &other).is_err(),
                "{line}"
            );
        }
    }
    assert!(with_path > 0);
}

/// The user's stages never pass as the helper's.
#[test]
fn check_argv_for_takes_root_stages_only() {
    let (_scratch, copy) = fixture_copy("argv-not-root");
    for (stage, argv) in one_per_stage(&copy) {
        let got = check_argv_for(stage, argv.as_slice(), &test_id());
        if stage.runs_as_root() {
            assert_eq!(got, Ok(()), "{stage:?}");
        } else {
            assert_eq!(got, Err(GuardError::NotRoot(stage)), "{stage:?}");
        }
    }
}

/// A removal takes names only: no repository, no option, no path.
#[test]
fn a_removal_operand_is_a_name_only() {
    let (_scratch, copy) = fixture_copy("argv-names");
    let mut name_stages = Vec::new();
    for (stage, argv) in one_per_stage(&copy) {
        if stage.operands() != Operands::Names {
            continue;
        }
        name_stages.push(stage);
        let with = |operands: &[&str]| {
            let mut parts = argv.as_slice().to_vec();
            let at = parts.iter().position(|p| p == "--").unwrap();
            parts.truncate(at + 1);
            parts.extend(operands.iter().map(OsString::from));
            check_argv(stage, &parts)
        };
        for good in ["vlc", "libc++", "a.b_c@d+e-f"] {
            assert_eq!(with(&[good]), Ok(()), "{stage:?} {good:?}");
        }
        assert_eq!(with(&["vlc", "gimp"]), Ok(()), "{stage:?}");
        for bad in [
            "extra/vlc",
            "local/vlc",
            "https://x",
            "/usr/bin/vlc",
            "./vlc",
            "-vlc",
            "-",
            "--",
            "--cascade",
            ".vlc",
            "a b",
            "",
        ] {
            assert_eq!(
                with(&["vlc", bad]),
                Err(GuardError::BadOperand(bad.into())),
                "{stage:?} {bad:?}"
            );
        }
        // Without `--`, an option is an option: refused by name.
        let mut parts = argv.as_slice().to_vec();
        let at = parts.iter().position(|p| p == "--").unwrap();
        parts.remove(at);
        parts.insert(at, OsString::from("--cascade"));
        assert_eq!(
            check_argv(stage, &parts),
            Err(GuardError::NotAllowed(stage, "--cascade".into()))
        );
    }
    assert_eq!(
        name_stages,
        [
            Stage::RemovePlan,
            Stage::RemoveCommit,
            Stage::RemoveTargetsPlan,
            Stage::RemoveTargetsCommit
        ]
    );
}

/// The commit installs the files the download step put in pacman's cache:
/// the system's, since neither step names another (`--cachedir`, nor a
/// `--config`, `--root` or `--sysroot` that would move it).
#[test]
fn the_download_and_the_commit_use_the_same_system_cache() {
    let id = test_id();
    let sync = RootSync::new(root_targets(&["extra/a", "b"]));
    for argv in [sync.download_step(&id), sync.commit_step(&id)] {
        let options: Vec<&str> = argv
            .args()
            .iter()
            .take_while(|part| *part != "--")
            .map(|part| part.to_str().unwrap())
            .collect();
        for moved in ["--cachedir", "--config", "--root", "-r", "--sysroot"] {
            assert!(
                options.iter().all(|part| !part.starts_with(moved)),
                "{moved}: {options:?}"
            );
        }
    }
}

#[test]
#[should_panic(expected = "--cachedir is not allowed in Commit")]
fn the_commit_cannot_name_another_cache() {
    let _ = Argv::new(
        Stage::Commit,
        os(&[
            "/usr/bin/pacman",
            "--noprogressbar",
            "--cachedir",
            "/elsewhere",
            "-Su",
            "--needed",
        ]),
    );
}

#[test]
#[should_panic(expected = "--cachedir is not allowed in Download")]
fn the_download_step_cannot_name_another_cache() {
    let _ = Argv::new(
        Stage::Download,
        os(&[
            "/usr/bin/pacman",
            "--cachedir",
            "/elsewhere",
            "-Syuw",
            "--needed",
            "--noconfirm",
            "--ask",
            "64",
        ]),
    );
}

/// `argv` as text with its one `--dbpath <path>` pair taken out.
fn without_dbpath(argv: &Argv) -> Vec<String> {
    let mut parts = strings(argv);
    let at = parts
        .iter()
        .position(|part| part == "--dbpath")
        .expect("a --dbpath pair");
    parts.drain(at..at + 2);
    assert!(!parts.iter().any(|part| part == "--dbpath"), "{parts:?}");
    parts
}

/// The app's removal preview is the helper's removal plan on another
/// database path: the tail is written twice (`RemovePreviewQuery::argv`
/// and `remove_plan_parts`), so a change on one side alone fails here.
#[test]
fn the_removal_preview_is_the_helpers_removal_plan_on_the_copy() {
    let (_scratch, copy) = fixture_copy("argv-remove-parity");
    for names in [&["vlc"][..], &["vlc", "libvlc"]] {
        let names: Vec<PackageName> = names.iter().map(|n| n.parse().unwrap()).collect();
        for mode in [RemoveMode::WithOrphans, RemoveMode::TargetsOnly] {
            let app = PackageRemove::new(names.clone(), mode);
            let preview = copy.remove_query(&app).argv();
            let helpers = RootRemove::new(names.clone(), mode).plan_step(&test_id());
            assert_eq!(without_dbpath(&preview), strings(&helpers));
            assert_eq!(strings(&app.plan_step()), strings(&helpers));
        }
    }
}

/// The app's update preview (`-Sup` on the private copy, no target) is the
/// helper's own `sysupgrade` plan on another database path; the two print
/// formats differ only by the download size the app reads, appended last.
/// A change of the tail on one side alone fails here.
#[test]
fn the_update_preview_is_the_helpers_sysupgrade_plan_on_the_copy() {
    assert_eq!(PLAN_PRINT_FORMAT, format!("{ROOT_PLAN_PRINT_FORMAT} %s"));
    let (_scratch, copy) = fixture_copy("argv-update-parity");
    let update = SyncInstall::system_update();
    assert!(update.targets().is_empty());
    let preview = copy.plan_query(update.targets().to_vec()).argv();
    let helpers = RootSync::new(Vec::new());
    let mut app = without_dbpath(&preview);
    let format = app
        .iter()
        .position(|part| part == PLAN_PRINT_FORMAT)
        .expect("the app's print format");
    app[format] = ROOT_PLAN_PRINT_FORMAT.to_string();
    let own = test_id();
    assert_eq!(app, without_dbpath(&helpers.plan_step(&own)));
    // The steps after the plan are one builder's on both sides.
    assert_eq!(
        update.download_step(&HelperDbPath::new(&own)),
        helpers.download_step(&own)
    );
    assert_eq!(update.commit_step(), helpers.commit_step(&own));
}

/// Whether `argv` asks for a refresh (`y`, `--refresh`) and, if so, also
/// for the upgrade (`u`, `--sysupgrade`).
fn refresh_has_upgrade(parts: &[String]) -> bool {
    let options = || {
        parts[1..]
            .iter()
            .take_while(|part| part.as_str() != "--")
            .filter(|part| part.starts_with('-'))
    };
    let has = |letter: char, name: &str| {
        options().any(|part| match part.strip_prefix("--") {
            Some(long) => long == name,
            None => part.contains(letter),
        })
    };
    !has('y', "refresh") || has('u', "sysupgrade")
}

/// No argv of the system update refreshes the databases without the
/// upgrade, and no code path can build one that does: the two private
/// constructors of [`Argv`] run [`check_argv`], which refuses a refresh with
/// no upgrade at every stage, before its allow-list. Every argv the
/// builders make, with its `u` taken out or its `-u` swapped for a `-y`, is
/// refused as a partial upgrade.
#[test]
fn no_argv_can_refresh_without_upgrading() {
    let (_scratch, copy) = fixture_copy("argv-no-bare-sy");
    let update = SyncInstall::system_update();
    let root = RootSync::new(Vec::new());
    let own = test_id();
    let update_path = [
        update.argv(),
        copy.plan_query(update.targets().to_vec()).argv(),
        update.download_step(&helper_db()),
        update.commit_step(),
        root.plan_step(&own),
        root.download_step(&own),
        root.commit_step(&own),
    ];
    for argv in &update_path {
        assert!(refresh_has_upgrade(&strings(argv)), "{argv:?}");
    }
    assert!(update.download_step_for_reading().contains(" -Syuw "));
    // The preview and the commit never refresh: only the helper's own
    // download step does, into its private databases.
    for argv in [&update_path[1], &update_path[3], &update_path[4]] {
        assert!(!strings(argv).iter().any(|part| part.starts_with("-Sy")));
    }
    for (stage, argv) in production(&copy) {
        assert!(refresh_has_upgrade(&strings(&argv)), "{argv:?}");
        let parts = argv.as_slice();
        for (at, part) in parts.iter().enumerate() {
            let text = part.to_str().unwrap();
            if !(text.starts_with("-S") && text.contains('u')) {
                continue;
            }
            for bare in [text.replace('u', ""), text.replace('u', "y")] {
                let bare = if bare.contains('y') {
                    bare
                } else {
                    format!("{bare}y")
                };
                let mut mutated = parts.to_vec();
                mutated[at] = OsString::from(&bare);
                assert_eq!(
                    check_argv(stage, &mutated),
                    Err(GuardError::PartialUpgrade),
                    "{mutated:?}"
                );
                if stage.runs_as_root() {
                    assert_eq!(
                        check_argv_for(stage, &mutated, &own),
                        Err(GuardError::PartialUpgrade),
                        "{mutated:?}"
                    );
                }
            }
        }
    }
    for stage in Stage::ALL {
        for lone in [
            &[PACMAN, "-Sy"][..],
            &[PACMAN, "-S", "--refresh"],
            &[PACMAN, "--sync", "-y"],
            &[PACMAN, "-Syy", "--needed"],
        ] {
            assert_eq!(
                check_argv(stage, &os(lone)),
                Err(GuardError::PartialUpgrade),
                "{stage:?} {lone:?}"
            );
        }
    }
}

/// The AUR install's commands, frozen: the build's own files only, by
/// their full path in the build's own folder, and the plan's repository
/// packages on the helper's own databases (section 9.7).
#[test]
fn the_aur_install_commands_are_frozen() {
    let own = test_id();
    let built = built_install(
        &["foo-1-1-x86_64.pkg.tar.zst", "foo-doc-1-1-any.pkg.tar.zst"],
        &["extra/zlib"],
    );
    let db = helper_db();
    let db = db.as_os_str().to_str().unwrap();
    assert_eq!(
        strings(&built.deps_download_step(&own).unwrap()),
        [
            "/usr/bin/pacman",
            "--dbpath",
            db,
            "-Sw",
            "--needed",
            "--noconfirm",
            "--ask",
            "64",
            "--",
            "extra/zlib",
        ]
    );
    let folder = format!("/var/cache/hyprnux-store/built/{TEST_ID}");
    assert_eq!(
        strings(&built.install_step(&own)),
        [
            "/usr/bin/pacman".to_string(),
            "--noprogressbar".into(),
            "-U".into(),
            "--".into(),
            format!("{folder}/foo-1-1-x86_64.pkg.tar.zst"),
            format!("{folder}/foo-doc-1-1-any.pkg.tar.zst"),
        ]
    );
    assert_eq!(
        strings(&CheckerPlan::new(built.files().to_vec()).argv()),
        [
            "/usr/bin/pacman",
            "--dbpath",
            "/hyprnux/db",
            "--logfile",
            "/dev/null",
            "-Up",
            "--print-format",
            "%r/%n %v",
            "--",
            "/hyprnux/built/foo-1-1-x86_64.pkg.tar.zst",
            "/hyprnux/built/foo-doc-1-1-any.pkg.tar.zst",
        ]
    );
    // No repository package: no download step.
    assert_eq!(
        built_install(&["foo-1-1-x86_64.pkg.tar.zst"], &[]).deps_download_step(&own),
        None
    );
    assert!(Stage::BuiltInstall.changes_system());
    assert!(!Stage::BuiltDepsDownload.changes_system());
    assert!(!Stage::CheckerPlan.runs_as_root());
    assert_eq!(
        BUILT_OPERANDS_MAX,
        crate::helper::aur::protocol::BUILT_FILES_MAX
    );
}

/// The AUR `-U` takes only its own build folder's files: one to
/// [`BUILT_OPERANDS_MAX`], each once, each a plain package file name in
/// `built/<own>/`.
#[test]
fn an_aur_install_operand_is_its_own_built_file() {
    let own = test_id();
    let argv = built_install(&["foo-1-1-x86_64.pkg.tar.zst"], &[]).install_step(&own);
    let with = |operands: &[String]| {
        let mut parts = argv.as_slice().to_vec();
        let at = parts.iter().position(|p| p == "--").unwrap();
        parts.truncate(at + 1);
        parts.extend(operands.iter().map(OsString::from));
        parts
    };
    let folder = format!("{BUILT_DIR}/{TEST_ID}");
    let file = |name: &str| format!("{folder}/{name}");
    let good = file("foo-1-1-x86_64.pkg.tar.zst");
    assert_eq!(
        check_argv_for(
            Stage::BuiltInstall,
            &with(std::slice::from_ref(&good)),
            &own
        ),
        Ok(())
    );
    let eight: Vec<String> = (0..8)
        .map(|n| file(&format!("p{n}-1-1-any.pkg.tar.zst")))
        .collect();
    assert_eq!(
        check_argv_for(Stage::BuiltInstall, &with(&eight), &own),
        Ok(())
    );
    let nine: Vec<String> = (0..9)
        .map(|n| file(&format!("p{n}-1-1-any.pkg.tar.zst")))
        .collect();
    assert_eq!(
        check_argv_for(Stage::BuiltInstall, &with(&nine), &own),
        Err(GuardError::OperandCount(Stage::BuiltInstall, 9))
    );
    assert_eq!(
        check_argv_for(Stage::BuiltInstall, &with(&[]), &own),
        Err(GuardError::OperandCount(Stage::BuiltInstall, 0))
    );
    assert_eq!(
        check_argv_for(
            Stage::BuiltInstall,
            &with(&[good.clone(), good.clone()]),
            &own
        ),
        Err(GuardError::RepeatedOperand(OsString::from(&good)))
    );
    let other_id =
        format!("{BUILT_DIR}/ffeeddccbbaa99887766554433221100/foo-1-1-x86_64.pkg.tar.zst");
    for bad in [
        other_id.as_str(),
        "/var/cache/pacman/pkg/foo-1-1-x86_64.pkg.tar.zst",
        "foo-1-1-x86_64.pkg.tar.zst",
        "extra/foo",
        "https://example.org/foo-1-1-x86_64.pkg.tar.zst",
        &file("../foo-1-1-x86_64.pkg.tar.zst"),
        &file("sub/foo-1-1-x86_64.pkg.tar.zst"),
        &file("foo-1-1-x86_64.pkg.tar.zst.sig"),
        &format!("{folder}//foo-1-1-x86_64.pkg.tar.zst"),
    ] {
        assert!(
            check_argv_for(Stage::BuiltInstall, &with(&[bad.to_string()]), &own).is_err(),
            "{bad}"
        );
    }
    // The checker's plan names its bind, nothing else.
    let plan = CheckerPlan::new(vec!["foo-1-1-x86_64.pkg.tar.zst".parse().unwrap()]).argv();
    let mut parts = plan.as_slice().to_vec();
    *parts.last_mut().unwrap() = OsString::from(&good);
    assert!(check_argv(Stage::CheckerPlan, &parts).is_err());
    *parts.last_mut().unwrap() = OsString::from("/hyprnux/built/../db/x-1-1-any.pkg.tar.zst");
    assert!(check_argv(Stage::CheckerPlan, &parts).is_err());
    // The deps download takes repository packages only, the repository
    // named.
    let download = built_install(&["foo-1-1-x86_64.pkg.tar.zst"], &["extra/zlib"])
        .deps_download_step(&own)
        .unwrap();
    for bad in ["zlib", "extra/zlib/x", "/var/cache/x.pkg.tar.zst", "-zlib"] {
        let mut parts = download.as_slice().to_vec();
        *parts.last_mut().unwrap() = OsString::from(bad);
        assert!(
            check_argv_for(Stage::BuiltDepsDownload, &parts, &own).is_err(),
            "{bad}"
        );
    }
}

/// A local install's two root commands are the AUR install's on root's one
/// copy: the `-U` of `built/<own>/package.pkg.tar.zst` and nothing else,
/// and its plan in print mode on the helper's databases. Every option that
/// would weaken the `-U` is refused, in every spelling.
#[test]
fn a_local_install_runs_the_frozen_u_on_root_s_copy_only() {
    use crate::helper::aur::protocol::LOCAL_PACKAGE_FILE;
    let own = test_id();
    let copy = format!("{BUILT_DIR}/{TEST_ID}/{LOCAL_PACKAGE_FILE}");
    let install = BuiltInstall::new(vec![LOCAL_PACKAGE_FILE.parse().unwrap()], Vec::new());
    let argv = install.install_step(&own);
    assert_eq!(
        strings(&argv),
        [
            "/usr/bin/pacman",
            "--noprogressbar",
            "-U",
            "--",
            copy.as_str()
        ]
    );
    assert_eq!(
        check_argv_for(Stage::BuiltInstall, argv.as_slice(), &own),
        Ok(())
    );
    let plan = install.plan_step(&own);
    assert_eq!(
        strings(&plan),
        [
            "/usr/bin/pacman".to_string(),
            "--dbpath".into(),
            format!("/run/hyprnux-store/{TEST_ID}/db"),
            "--logfile".into(),
            "/dev/null".into(),
            "-Up".into(),
            "--print-format".into(),
            "%r/%n %v".into(),
            "--".into(),
            copy.clone(),
        ]
    );
    assert_eq!(
        check_argv_for(Stage::BuiltPlan, plan.as_slice(), &own),
        Ok(())
    );
    assert!(Stage::BuiltPlan.runs_as_root() && !Stage::BuiltPlan.changes_system());

    for added in [
        &["--overwrite", "*"][..],
        &["--overwrite=*"],
        &["--nodeps"],
        &["-d"],
        &["-dd"],
        &["--dbonly"],
        &["--root", "/tmp/x"],
        &["-r", "/tmp/x"],
        &["--sysroot", "/tmp/x"],
        &["--config", "/tmp/pacman.conf"],
        &["--hookdir", "/tmp/hooks"],
        &["--dbpath", "/tmp/db"],
        &["--noscriptlet"],
        &["--asdeps"],
        &["--noconfirm"],
        &["--ask", "4"],
        &["--needed"],
        &["-f"],
    ] {
        let mut parts = argv.as_slice().to_vec();
        let at = parts.iter().position(|p| p == "--").unwrap();
        for (n, arg) in added.iter().enumerate() {
            parts.insert(at + n, OsString::from(arg));
        }
        assert!(
            check_argv_for(Stage::BuiltInstall, &parts, &own).is_err(),
            "{added:?}"
        );
    }
    // Only root's copy of this transaction: never a file of the person's,
    // of another transaction, or a second file.
    for operands in [
        vec!["/home/someone/foo-1-1-x86_64.pkg.tar.zst".to_string()],
        vec![format!(
            "{BUILT_DIR}/ffeeddccbbaa99887766554433221100/{LOCAL_PACKAGE_FILE}"
        )],
        vec![format!("{copy}/../x.pkg.tar.zst")],
        vec![copy.clone(), copy.clone()],
    ] {
        for (stage, built) in [(Stage::BuiltInstall, &argv), (Stage::BuiltPlan, &plan)] {
            let mut parts = built.as_slice().to_vec();
            let at = parts.iter().position(|p| p == "--").unwrap();
            parts.truncate(at + 1);
            parts.extend(operands.iter().map(OsString::from));
            assert!(
                check_argv_for(stage, &parts, &own).is_err(),
                "{stage:?} {operands:?}"
            );
        }
    }
}
