//! The test seams of the root helper refuse when they cannot apply
//! (docs/privileged-helper.md section 8): `fake-pkexec` runs only the
//! helper built here, unprivileged, in a sandbox with stand-ins that are not
//! the real programs, and `fake-pacman` takes only the helper's argvs.

mod helper_support;

use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::Path;

use helper_support::{fixture, helper_dir, run, Ran, Sandbox};

const INSTALL: &str = "/usr/lib/hyprnux-store/hyprnux-store-helper-install";
const REFUSED: Option<i32> = Some(125);

const HELLO: &str = "{\"t\":\"hello\",\"protocol\":2}\n";

fn request(targets: &str) -> Vec<u8> {
    format!(
        "{HELLO}{{\"t\":\"request\",\"verb\":\"install\",\"scope\":\"system\",\"targets\":{targets},\"assumed\":{{}}}}\n"
    )
    .into_bytes()
}

/// Refused by `fake-pkexec` itself: nothing ran, the helper said nothing.
fn assert_refused(ran: &Ran, why: &str) {
    assert_eq!(ran.code, REFUSED, "{ran:?}");
    assert!(ran.stdout.is_empty(), "the helper ran: {ran:?}");
    assert!(ran.stderr.contains(why), "{why}: {ran:?}");
}

/// The debug helper runs in the sandbox, with `PKEXEC_UID` set (its hello
/// comes after that check), reads `pacman-conf --repo-list` from the
/// stand-in and the protected list from the sandbox, and stops before
/// running anything else: a protected package from a repository only the
/// stand-in lists is refused before pacman runs.
#[cfg(debug_assertions)]
#[test]
fn fake_pkexec_runs_the_built_helper_in_its_sandbox() {
    let sandbox = Sandbox::new("pkexec-ok");
    sandbox.write_fake("repo-list", b"core\nextra\nother\n");
    let ran = sandbox.pkexec(INSTALL, "ok", &request("[\"other/sudo\"]"));
    assert!(
        ran.stdout.starts_with("{\"t\":\"hello\",\"protocol\":2,"),
        "{ran:?}"
    );
    assert!(
        ran.stdout.contains("\"code\":\"protected\""),
        "the protected list was read: {ran:?}"
    );
    assert_eq!(ran.code, Some(5), "{ran:?}");
    assert_eq!(sandbox.read_fake("mode"), "ok\n");
    assert_eq!(sandbox.read_fake("pacman.log"), "", "pacman never ran");
}

/// A repository the stand-in does not list is refused, which proves the
/// helper asked the stand-in rather than the system.
#[cfg(debug_assertions)]
#[test]
fn the_helper_reads_the_repository_list_from_its_stand_in() {
    let sandbox = Sandbox::new("pkexec-repos");
    sandbox.write_fake("repo-list", b"core\n");
    let ran = sandbox.pkexec(INSTALL, "ok", &request("[\"extra/tree\"]"));
    assert!(ran.stdout.contains("\"t\":\"refused\""), "{ran:?}");
    assert_eq!(ran.code, Some(2), "{ran:?}");
}

/// A release helper has no sandbox: `fake-pkexec` refuses it rather than
/// run it against the system.
#[cfg(not(debug_assertions))]
#[test]
fn fake_pkexec_refuses_a_release_helper() {
    let sandbox = Sandbox::new("pkexec-release");
    let ran = sandbox.pkexec(INSTALL, "ok", &request("[\"extra/tree\"]"));
    assert_refused(&ran, "no sandbox (a release build)");
}

#[test]
fn fake_pkexec_refuses_uid_0() {
    let sandbox = Sandbox::new("pkexec-root");
    let base = sandbox.base();
    let helpers = helper_dir();
    let ran = run(
        &fixture("fake-pkexec"),
        &[OsStr::new(INSTALL)],
        &[
            ("HYPRNUX_STORE_ROOT", base.as_os_str()),
            ("FAKE_PKEXEC_HELPERS", helpers.as_os_str()),
            ("FAKE_PKEXEC_CLAIM_ROOT", OsStr::new("1")),
        ],
        &request("[\"extra/tree\"]"),
    );
    assert_refused(&ran, "runs as uid 0");
}

#[test]
fn fake_pkexec_refuses_an_entry_point_not_shipped() {
    let sandbox = Sandbox::new("pkexec-entry");
    for entry in [
        "/usr/lib/hyprnux-store/hyprnux-store-helper-builder",
        // Not shipped until its `unlock` verb is written
        // (`docs/privileged-helper.md` section 4).
        "/usr/lib/hyprnux-store/hyprnux-store-helper-maintain",
        "/usr/lib/hyprnux-store/hyprnux-store-aurbuild-check",
        "/usr/lib/hyprnux-store/../hyprnux-store/hyprnux-store-helper-install",
        "/usr/bin/pacman",
        "hyprnux-store-helper-install",
    ] {
        let ran = sandbox.pkexec(entry, "ok", b"");
        assert_refused(&ran, "not an entry point the package ships");
    }
}

/// The AUR entry points' scripted refusal: `aur.1`'s `hello`, the app's
/// two lines read, then `refused` with the mode's code and reason and the
/// code's exit; refused on a protocol 1 entry point.
#[cfg(debug_assertions)]
#[test]
fn fake_pkexec_speaks_an_aur_refusal() {
    let sandbox = Sandbox::new("pkexec-aur-refuse");
    let app = b"{\"t\":\"hello\",\"protocol\":\"aur.1\"}\n{\"t\":\"request\"}\n";
    let install_aur = "/usr/lib/hyprnux-store/hyprnux-store-helper-install-aur";
    for (mode, code, reason, exit) in [
        (
            "aur-refuse:build_check:system_outdated",
            "build_check",
            Some("system_outdated"),
            6,
        ),
        (
            "aur-refuse:build_failed:fetch_failed",
            "build_failed",
            Some("fetch_failed"),
            12,
        ),
        ("aur-refuse:unsafe_install", "unsafe_install", None, 10),
    ] {
        let ran = sandbox.pkexec(install_aur, mode, app);
        assert_eq!(ran.code, Some(exit), "{ran:?}");
        let lines: Vec<serde_json::Value> = ran
            .stdout
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(lines[0]["t"], "hello");
        assert_eq!(lines[0]["protocol"], "aur.1");
        assert_eq!(lines[1]["code"], code);
        assert_eq!(lines[1]["detail"]["reason"].as_str(), reason);
        assert!(sandbox
            .read_fake("checker")
            .contains("hyprnux-store-aurbuild-check"));
    }
    let ran = sandbox.pkexec(INSTALL, "aur-refuse:build_check", b"");
    assert_refused(&ran, "is for the AUR entry points");
    let ran = sandbox.pkexec(install_aur, "aur-refuse:nope", app);
    assert_refused(&ran, "not an aur.1 refusal code");
}

/// The AUR build's scripted run reads the recipe the request sizes, sends
/// the plan's fixture, and checks the answer: only a `confirm` with the
/// sha256 of the plan's line goes on to `built`; another hash is refused
/// `hash`, and a `cancel` ends it with nothing more. Each AUR mode runs on
/// its own entry point only.
#[cfg(debug_assertions)]
#[test]
fn fake_pkexec_checks_the_answer_to_the_aur_builds_plan() {
    use sha2::{Digest, Sha256};

    let sandbox = Sandbox::new("pkexec-aur-build");
    let build = "/usr/lib/hyprnux-store/hyprnux-store-helper-build";
    let install_aur = "/usr/lib/hyprnux-store/hyprnux-store-helper-install-aur";
    let app = |answer: &str| {
        format!(
            "{{\"t\":\"hello\",\"protocol\":\"aur.1\"}}\n\
             {{\"t\":\"request\",\"build\":{{\"nodes\":[\
             {{\"base\":\"foo\",\"files\":[{{\"size\":3}}]}},\
             {{\"base\":\"libbar\",\"files\":[{{\"size\":2}}]}}]}}}}\n\
             abcde{answer}\n"
        )
        .into_bytes()
    };
    let last = |ran: &Ran| ran.stdout.lines().last().unwrap_or_default().to_string();

    let wrong = format!("{{\"t\":\"confirm\",\"hash\":\"{}\"}}", "0".repeat(64));
    let ran = sandbox.pkexec(build, "aur-build-ok", &app(&wrong));
    assert_eq!(ran.code, Some(6), "{ran:?}");
    assert_eq!(last(&ran), r#"{"t":"refused","code":"hash","detail":{}}"#);
    assert_eq!(sandbox.read_fake("aur.recipe"), "abcde");
    let evaluated = ran.stdout.matches(r#""phase":"evaluating""#).count();
    assert_eq!(evaluated, 2, "{ran:?}");

    let plan = ran
        .stdout
        .lines()
        .find(|line| line.starts_with(r#"{"t":"build_plan","#))
        .unwrap();
    let hash: String = Sha256::digest(plan.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let right = format!("{{\"t\":\"confirm\",\"hash\":\"{hash}\"}}");
    let ran = sandbox.pkexec(build, "aur-build-ok", &app(&right));
    assert_eq!(ran.code, Some(0), "{ran:?}");
    assert!(last(&ran).starts_with(r#"{"t":"built","#), "{ran:?}");

    let ran = sandbox.pkexec(build, "aur-build-ok", &app(r#"{"t":"cancel"}"#));
    assert_eq!(ran.code, Some(8), "{ran:?}");
    assert_eq!(last(&ran), plan);

    let ran = sandbox.pkexec(install_aur, "aur-build-ok", b"");
    assert_refused(&ran, "is for the build entry point");
    let ran = sandbox.pkexec(build, "aur-install-ok", b"");
    assert_refused(&ran, "is for the install-aur entry point");
    let ran = sandbox.pkexec(build, "aur-build-failed:Bad", b"");
    assert_refused(&ran, "bad mode");
}

#[test]
fn fake_pkexec_refuses_a_missing_or_unusable_sandbox() {
    let sandbox = Sandbox::new("pkexec-sandbox");
    let helpers = helper_dir();
    let base = sandbox.base();
    let link = base.parent().unwrap().join("link");
    symlink(&base, &link).unwrap();
    // A link above the sandbox.
    let above = base.parent().unwrap().join("above");
    symlink(base.parent().unwrap(), &above).unwrap();
    let through = above.join("root");
    let outside = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let cases: [(Option<&OsStr>, &str); 6] = [
        (None, "no sandbox"),
        (Some(OsStr::new("relative/root")), "not absolute"),
        (Some(OsStr::new("/")), "not in a test-scratch folder"),
        (Some(outside.as_os_str()), "not in a test-scratch folder"),
        (Some(link.as_os_str()), "not a folder"),
        (Some(through.as_os_str()), "through a link"),
    ];
    for (root, why) in cases {
        let mut env = vec![("FAKE_PKEXEC_HELPERS", helpers.as_os_str())];
        if let Some(root) = root {
            env.push(("HYPRNUX_STORE_ROOT", root));
        }
        let ran = run(&fixture("fake-pkexec"), &[OsStr::new(INSTALL)], &env, b"");
        assert_refused(&ran, why);
    }
}

#[test]
fn fake_pkexec_refuses_a_helper_folder_of_the_system() {
    let sandbox = Sandbox::new("pkexec-helpers");
    let base = sandbox.base();
    for helpers in ["/usr/lib/hyprnux-store", "/usr/bin", "/opt"] {
        let ran = run(
            &fixture("fake-pkexec"),
            &[OsStr::new(INSTALL)],
            &[
                ("HYPRNUX_STORE_ROOT", base.as_os_str()),
                ("FAKE_PKEXEC_HELPERS", OsStr::new(helpers)),
            ],
            b"",
        );
        assert_eq!(ran.code, REFUSED, "{helpers}: {ran:?}");
        assert!(ran.stdout.is_empty(), "{ran:?}");
    }
}

/// A stand-in that is missing, a link (to the real program or not), or a
/// copy of the real program: refused, and nothing runs. Debug only: a
/// release helper is refused before the stand-ins are looked at.
#[cfg(debug_assertions)]
#[test]
fn fake_pkexec_refuses_a_stand_in_that_is_the_real_program() {
    let sandbox = Sandbox::new("pkexec-stand-in");
    let pacman = sandbox.at("/usr/bin/pacman");

    fs::remove_file(&pacman).unwrap();
    assert_refused(
        &sandbox.pkexec(INSTALL, "ok", b""),
        "no stand-in for /usr/bin/pacman",
    );

    symlink("/usr/bin/pacman", &pacman).unwrap();
    assert_refused(&sandbox.pkexec(INSTALL, "ok", b""), "is a link");
    fs::remove_file(&pacman).unwrap();

    if std::path::Path::new("/usr/bin/pacman").is_file() {
        fs::copy("/usr/bin/pacman", &pacman).unwrap();
        assert_refused(
            &sandbox.pkexec(INSTALL, "ok", b""),
            "is a copy of the real program",
        );
        fs::remove_file(&pacman).unwrap();
    }

    helper_support::place_fixture(fixture("fake-pacman"), &pacman);
    let conf = sandbox.at("/usr/bin/pacman-conf");
    fs::remove_file(&conf).unwrap();
    symlink("/usr/bin/pacman-conf", &conf).unwrap();
    assert_refused(&sandbox.pkexec(INSTALL, "ok", b""), "is a link");
}

/// The prompt modes answer as pkexec would. Debug only, as above.
#[cfg(debug_assertions)]
#[test]
fn fake_pkexec_modes_that_run_nothing() {
    let sandbox = Sandbox::new("pkexec-modes");
    for (mode, code) in [
        ("dismiss", Some(126)),
        ("denied", Some(127)),
        ("no-agent", Some(127)),
        ("fail:3", Some(3)),
        ("fail:0", REFUSED),
        ("bogus", REFUSED),
    ] {
        let ran = sandbox.pkexec(INSTALL, mode, &request("[\"extra/tree\"]"));
        assert_eq!(ran.code, code, "{mode}: {ran:?}");
        assert!(ran.stdout.is_empty(), "{mode}: {ran:?}");
    }
}

/// `fake-pacman` takes the helper's argv shapes only: anything else exits
/// 64 and does nothing.
#[test]
fn fake_pacman_refuses_an_unexpected_argv() {
    let sandbox = Sandbox::new("fake-pacman");
    let id = "00112233445566778899aabbccddeeff";
    fs::create_dir_all(sandbox.at(&format!("/run/hyprnux-store/{id}/db"))).unwrap();
    let db = format!("/run/hyprnux-store/{id}/db");
    let pacman = sandbox.at("/usr/bin/pacman");
    let plan = |extra: &[&str]| -> Vec<String> {
        let mut argv: Vec<String> = [
            "--dbpath",
            &db,
            "--logfile",
            "/dev/null",
            "-Sup",
            "--needed",
            "--print-format",
            "%r/%n %v",
        ]
        .iter()
        .map(|arg| arg.to_string())
        .collect();
        argv.extend(extra.iter().map(|arg| arg.to_string()));
        argv
    };
    let run_with = |argv: &[String]| {
        let argv: Vec<&OsStr> = argv.iter().map(OsStr::new).collect();
        run(&pacman, &argv, &[], b"")
    };
    // The helper's own shape runs.
    assert_eq!(run_with(&plan(&["--", "tree"])).code, Some(0));
    let other_id = "/run/hyprnux-store/ffeeddccbbaa99887766554433221100/db".to_string();
    for argv in [
        vec!["-Syu".to_string()],
        vec!["-S".to_string(), "tree".to_string()],
        vec!["--version".to_string()],
        plan(&["--overwrite", "*", "--", "tree"]),
        plan(&["tree"]),
        plan(&["--", "-tree"]),
        {
            let mut argv = plan(&["--", "tree"]);
            argv[1] = other_id.clone();
            argv
        },
        {
            let mut argv = plan(&["--", "tree"]);
            argv[1] = "/var/lib/pacman".to_string();
            argv
        },
    ] {
        let ran = run_with(&argv);
        assert_eq!(ran.code, Some(64), "{argv:?}: {ran:?}");
        assert!(ran.stdout.is_empty(), "{argv:?}: {ran:?}");
    }
    // Not started from a sandbox's /usr/bin/pacman.
    let ran = run(
        &fixture("fake-pacman"),
        &[OsStr::new("--version")],
        &[],
        b"",
    );
    assert_eq!(ran.code, Some(64), "{ran:?}");
}

/// Started with `SIGINT` ignored, `fake-pacman` and `fake-pkexec` refuse
/// at once: `exec` keeps an ignored signal ignored and a script cannot trap
/// one ignored when it starts, so an interruption test would otherwise wait
/// for a `SIGINT` that changes nothing. The other signals ignored, they go
/// on (here to their next refusal).
#[test]
fn the_stand_ins_refuse_sigint_ignored() {
    const IGNORED: &str = "SIGINT is ignored in the test process";
    let pacman = fixture("fake-pacman");
    let pkexec = fixture("fake-pkexec");
    let started = |ignore: &str, program: &Path, args: &[&str]| {
        let mut argv = vec![OsStr::new(ignore), OsStr::new("--"), program.as_os_str()];
        argv.extend(args.iter().map(OsStr::new));
        run(Path::new("/usr/bin/env"), &argv, &[], b"")
    };
    for (program, args) in [(&pacman, &["-Syw"][..]), (&pkexec, &[INSTALL][..])] {
        let ran = started("--ignore-signal=INT", program, args);
        assert_eq!(ran.code, REFUSED, "{program:?}: {ran:?}");
        assert!(ran.stdout.is_empty(), "{program:?}: {ran:?}");
        assert!(ran.stderr.contains(IGNORED), "{program:?}: {ran:?}");
    }
    let ran = started("--ignore-signal=QUIT,HUP,TERM", &pacman, &["-Syw"]);
    assert_eq!(ran.code, Some(64), "{ran:?}");
    assert!(
        ran.stderr
            .contains("not started as <sandbox>/usr/bin/pacman"),
        "{ran:?}"
    );
    let ran = started("--ignore-signal=QUIT,HUP,TERM", &pkexec, &[INSTALL]);
    assert_refused(&ran, "no sandbox");
    assert!(!ran.stderr.contains(IGNORED), "{ran:?}");
}

#[test]
fn fake_pacman_conf_answers_its_two_calls_only() {
    let sandbox = Sandbox::new("fake-pacman-conf");
    let conf = sandbox.at("/usr/bin/pacman-conf");
    let ran = run(&conf, &[OsStr::new("--repo-list")], &[], b"");
    assert_eq!((ran.code, ran.stdout.as_str()), (Some(0), "core\nextra\n"));
    let ran = run(&conf, &[], &[], b"");
    assert!(ran.stdout.starts_with("[options]\n"), "{ran:?}");
    let ran = run(
        &conf,
        &[OsStr::new("--config"), OsStr::new("/etc/x")],
        &[],
        b"",
    );
    assert_eq!(ran.code, Some(64), "{ran:?}");
}

/// The two other program stand-ins are required as pacman's are: a missing
/// one is refused, and nothing runs. Debug only, as above.
#[cfg(debug_assertions)]
#[test]
fn fake_pkexec_refuses_a_missing_systemd_stand_in() {
    for program in ["/usr/bin/systemd-run", "/usr/bin/systemd-inhibit"] {
        let sandbox = Sandbox::new("pkexec-systemd");
        fs::remove_file(sandbox.at(program)).unwrap();
        assert_refused(
            &sandbox.pkexec(INSTALL, "ok", b""),
            &format!("no stand-in for {program}"),
        );
        symlink(program, sandbox.at(program)).unwrap();
        assert_refused(&sandbox.pkexec(INSTALL, "ok", b""), "is a link");
    }
}

/// The keyring repair's three stand-ins are required as pacman's are: a
/// missing one, or a link (to the real program or not), is refused, and
/// nothing runs. Debug only, as above.
#[cfg(debug_assertions)]
#[test]
fn fake_pkexec_refuses_a_missing_keyring_stand_in() {
    for program in [
        "/usr/bin/pacman-key",
        "/usr/bin/gpg",
        "/usr/share/libalpm/scripts/hyprnux-keyring-check",
    ] {
        let sandbox = Sandbox::new("pkexec-keyring");
        fs::remove_file(sandbox.at(program)).unwrap();
        assert_refused(
            &sandbox.pkexec(INSTALL, "keyring-repair-ok", b""),
            &format!("no stand-in for {program}"),
        );
        symlink(program, sandbox.at(program)).unwrap();
        assert_refused(
            &sandbox.pkexec(INSTALL, "keyring-repair-ok", b""),
            "is a link",
        );
        fs::remove_file(sandbox.at(program)).unwrap();
        symlink(fixture("fake-pacman"), sandbox.at(program)).unwrap();
        assert_refused(&sandbox.pkexec(INSTALL, "ok", b""), "is a link");
    }
}

/// `fake-pacman-key`, `fake-gpg` and the check's stand-in take the store's
/// exact argvs only: anything else (`--init`, `--recv-keys`, a key id, a
/// home off the run folder, another key file) exits 64 and does nothing
/// but log its argv. A right argv started otherwise than the store does
/// (stdin a pipe, not `/dev/null`) is refused too, 65.
#[test]
fn the_keyring_stand_ins_refuse_an_unexpected_argv() {
    let sandbox = Sandbox::new("fake-keyring");
    let id = "00112233445566778899aabbccddeeff";
    let home = format!("/run/hyprnux-store/{id}/gpg-helper");
    fs::create_dir_all(sandbox.at(&home)).unwrap();
    fs::set_permissions(sandbox.at(&home), fs::Permissions::from_mode(0o700)).unwrap();
    let gpg = |file: &str, home: &str| -> Vec<String> {
        [
            "--homedir",
            home,
            "--batch",
            "--no-autostart",
            "--no-options",
            "--with-colons",
            "--show-keys",
            "--",
            file,
        ]
        .map(String::from)
        .to_vec()
    };
    let owned = |argv: &[&str]| -> Vec<String> { argv.iter().map(|a| a.to_string()).collect() };
    let cases: Vec<(&str, Vec<String>)> = vec![
        ("/usr/bin/pacman-key", owned(&["--init"])),
        ("/usr/bin/pacman-key", owned(&["--populate"])),
        ("/usr/bin/pacman-key", owned(&["--populate", "hyprnux"])),
        // Arch's populate alone is no longer the store's.
        ("/usr/bin/pacman-key", owned(&["--populate", "archlinux"])),
        (
            "/usr/bin/pacman-key",
            owned(&["--populate", "archlinux", "x"]),
        ),
        (
            "/usr/bin/pacman-key",
            owned(&["--recv-keys", "3DA59F85B9821E2C"]),
        ),
        (
            "/usr/bin/pacman-key",
            owned(&["--lsign-key", "3DA59F85B9821E2C"]),
        ),
        (
            "/usr/bin/pacman-key",
            owned(&["--populate", "archlinux", "hyprnux", "--updatedb"]),
        ),
        ("/usr/bin/gpg", owned(&["--recv-keys", "3DA59F85B9821E2C"])),
        (
            "/usr/bin/gpg",
            gpg("/usr/share/pacman/keyrings/other.gpg", &home),
        ),
        (
            "/usr/bin/gpg",
            gpg(
                "/usr/share/pacman/keyrings/archlinux.gpg",
                "/etc/pacman.d/gnupg",
            ),
        ),
        (
            "/usr/bin/gpg",
            gpg("/usr/share/pacman/keyrings/archlinux.gpg", "/root/.gnupg"),
        ),
        (
            "/usr/share/libalpm/scripts/hyprnux-keyring-check",
            owned(&["/etc/pacman.d/gnupg", "/usr/share/pacman/keyrings", "other"]),
        ),
        (
            "/usr/share/libalpm/scripts/hyprnux-keyring-check",
            owned(&["/root/.gnupg", "/usr/share/pacman/keyrings", "hyprnux"]),
        ),
        (
            "/usr/share/libalpm/scripts/hyprnux-keyring-check",
            owned(&["/etc/pacman.d/gnupg", "/usr/share/pacman/keyrings"]),
        ),
    ];
    let run_with = |program: &str, argv: &[String]| {
        let argv: Vec<&OsStr> = argv.iter().map(OsStr::new).collect();
        run(&sandbox.at(program), &argv, &[], b"")
    };
    for (program, argv) in &cases {
        let ran = run_with(program, argv);
        assert_eq!(ran.code, Some(64), "{program} {argv:?}: {ran:?}");
        assert!(ran.stderr.contains("unexpected argv"), "{ran:?}");
        assert!(ran.stdout.is_empty(), "{ran:?}");
    }
    assert_eq!(sandbox.read_fake("pacman-key.log").lines().count(), 8);
    assert!(!sandbox.at("/fake/populate.done").exists());
    // The right argvs, started with stdin a pipe.
    for (program, argv) in [
        (
            "/usr/bin/pacman-key",
            owned(&["--populate", "archlinux", "hyprnux"]),
        ),
        (
            "/usr/bin/gpg",
            gpg("/usr/share/pacman/keyrings/hyprnux.gpg", &home),
        ),
        (
            "/usr/share/libalpm/scripts/hyprnux-keyring-check",
            owned(&[
                "/etc/pacman.d/gnupg",
                "/usr/share/pacman/keyrings",
                "hyprnux",
            ]),
        ),
    ] {
        let ran = run_with(program, &argv);
        assert_eq!(ran.code, Some(65), "{program}: {ran:?}");
    }
    assert!(!sandbox.at("/fake/populate.done").exists());
}

/// `FAKE_PKEXEC_UMASK` takes four octal digits only.
#[cfg(debug_assertions)]
#[test]
fn fake_pkexec_refuses_a_bad_umask() {
    let sandbox = Sandbox::new("pkexec-umask");
    let base = sandbox.base();
    let helpers = helper_dir();
    for umask in ["022", "0999", "00022", "u=rwx", ""] {
        let ran = run(
            &fixture("fake-pkexec"),
            &[OsStr::new(INSTALL)],
            &[
                ("HYPRNUX_STORE_ROOT", base.as_os_str()),
                ("FAKE_PKEXEC_HELPERS", helpers.as_os_str()),
                ("FAKE_PKEXEC_UMASK", OsStr::new(umask)),
            ],
            b"",
        );
        if umask.is_empty() {
            // Unset in effect: the helper runs.
            assert_ne!(ran.code, REFUSED, "{ran:?}");
        } else {
            assert_refused(&ran, "bad umask");
        }
    }
}

const ID: &str = "0123456789abcdef0123456789abcdef";
/// The recorded fixtures' id, which no run may take.
const RESERVED_ID: &str = "00112233445566778899aabbccddeeff";

/// `fake-systemd-run` takes the unit's exact argv only, and
/// `fake-systemd-inhibit` the inhibitor's; anything else exits 64 and runs
/// nothing.
#[test]
fn fake_systemd_refuses_an_unexpected_argv() {
    let sandbox = Sandbox::new("fake-systemd");
    let run_dir = format!("/run/hyprnux-store/{ID}");
    fs::create_dir_all(sandbox.at(&run_dir)).unwrap();
    for file in ["commit.stdout", "commit.stderr"] {
        fs::write(sandbox.at(&format!("{run_dir}/{file}")), "").unwrap();
    }
    let inhibit: Vec<String> = [
        "/usr/bin/systemd-inhibit",
        "--what=shutdown:sleep:handle-lid-switch",
        "--mode=block",
        "--who=Hyprnux Store",
        "--why=Installing updates",
        "/usr/lib/hyprnux-store/hyprnux-store-commit",
        ID,
    ]
    .map(String::from)
    .to_vec();
    let unit: Vec<String> = [
        "--wait".to_string(),
        "--collect".to_string(),
        format!("--unit=hyprnux-store-commit-{ID}"),
        "-p".to_string(),
        format!("StandardOutput=file:{run_dir}/commit.stdout"),
        "-p".to_string(),
        format!("StandardError=file:{run_dir}/commit.stderr"),
        "-p".to_string(),
        "Environment=LC_ALL=C".to_string(),
    ]
    .into_iter()
    .chain(inhibit.iter().cloned())
    .collect();
    let run_with = |program: &str, argv: &[String]| {
        let argv: Vec<&OsStr> = argv.iter().map(OsStr::new).collect();
        run(&sandbox.at(program), &argv, &[], b"")
    };
    let mut cases: Vec<(&str, Vec<String>)> = Vec::new();
    for extra in ["--pipe", "--pty", "-pRuntimeMaxSec=1"] {
        let mut argv = unit.clone();
        argv.insert(0, extra.to_string());
        cases.push(("/usr/bin/systemd-run", argv));
    }
    let mut argv = unit.clone();
    argv.pop();
    cases.push(("/usr/bin/systemd-run", argv));
    let mut argv = unit.clone();
    *argv.last_mut().unwrap() = "ffeeddccbbaa99887766554433221100".to_string();
    cases.push(("/usr/bin/systemd-run", argv));
    let mut argv = unit.clone();
    argv[13] = "/usr/bin/true".to_string();
    cases.push(("/usr/bin/systemd-run", argv));
    let mut argv = inhibit[1..].to_vec();
    argv[1] = "--mode=delay".to_string();
    cases.push(("/usr/bin/systemd-inhibit", argv));
    let mut argv = inhibit[1..].to_vec();
    argv[4] = "/usr/bin/pacman".to_string();
    cases.push(("/usr/bin/systemd-inhibit", argv));
    for (program, argv) in cases {
        let ran = run_with(program, &argv);
        assert_eq!(ran.code, Some(64), "{program} {argv:?}: {ran:?}");
        assert!(ran.stderr.contains("unexpected argv"), "{ran:?}");
    }
    assert_eq!(
        fs::read_to_string(sandbox.at(&format!("{run_dir}/commit.stdout"))).unwrap(),
        ""
    );
}

/// `fake-systemd-inhibit` starts only the runner built here: not a runner
/// path it was not given, a program of the system, or a link.
#[test]
fn fake_systemd_inhibit_runs_only_the_built_runner() {
    let sandbox = Sandbox::new("fake-inhibit-runner");
    let argv: Vec<&OsStr> = [
        "--what=shutdown:sleep:handle-lid-switch",
        "--mode=block",
        "--who=Hyprnux Store",
        "--why=Installing updates",
        "/usr/lib/hyprnux-store/hyprnux-store-commit",
        ID,
    ]
    .map(OsStr::new)
    .to_vec();
    let inhibit = sandbox.at("/usr/bin/systemd-inhibit");
    let ran = run(&inhibit, &argv, &[], b"");
    assert_eq!(ran.code, Some(64), "{ran:?}");
    assert!(ran.stderr.contains("no runner"), "{ran:?}");

    let link = sandbox
        .base()
        .parent()
        .unwrap()
        .join("hyprnux-store-commit");
    symlink(env!("CARGO_BIN_EXE_hyprnux-store-commit"), &link).unwrap();
    let true_runner = sandbox
        .base()
        .parent()
        .unwrap()
        .join("bin/hyprnux-store-commit");
    fs::create_dir_all(true_runner.parent().unwrap()).unwrap();
    fs::copy("/usr/bin/true", &true_runner).unwrap();
    for (runner, why) in [
        (
            "/usr/lib/hyprnux-store/hyprnux-store-commit",
            "a system folder",
        ),
        ("/usr/bin/true", "not the runner"),
        ("relative/hyprnux-store-commit", "not the runner"),
        (link.to_str().unwrap(), "no built runner"),
        (true_runner.to_str().unwrap(), "no sandbox"),
    ] {
        sandbox.write_fake("runner", format!("{runner}\n").as_bytes());
        let ran = run(&inhibit, &argv, &[], b"");
        assert_eq!(ran.code, Some(64), "{runner}: {ran:?}");
        assert!(ran.stderr.contains(why), "{runner}: {why}: {ran:?}");
    }
}

/// The runner takes exactly one transaction id: anything else exits 2 and
/// writes nothing.
#[test]
fn the_runner_takes_one_transaction_id() {
    let sandbox = Sandbox::new("runner-args");
    for args in [
        &[][..],
        &[ID, ID],
        &["x"],
        &[RESERVED_ID],
        &["0123456789ABCDEF0123456789ABCDEF"],
        &["../00112233445566778899aabbccddee"],
    ] {
        let ran = sandbox.runner(args);
        #[cfg(debug_assertions)]
        assert_eq!(ran.code, Some(2), "{args:?}: {ran:?}");
        #[cfg(not(debug_assertions))]
        assert!(matches!(ran.code, Some(1 | 2)), "{args:?}: {ran:?}");
        assert!(ran.stdout.is_empty(), "{ran:?}");
    }
    assert_eq!(sandbox.run_entries(), Vec::<String>::new());
}

/// A release runner refuses anyone but root, before it reads anything.
#[cfg(not(debug_assertions))]
#[test]
fn a_release_runner_runs_as_root_only() {
    let sandbox = Sandbox::new("runner-release");
    let ran = sandbox.runner(&[ID]);
    assert_eq!(ran.code, Some(1), "{ran:?}");
    assert!(ran.stderr.contains("root"), "{ran:?}");
}

/// A run folder as the helper leaves it for the runner: `<id>/` with
/// `db/sync/` and `cache/`, the given files in it.
#[cfg(debug_assertions)]
fn run_folder(sandbox: &Sandbox, files: &[(&str, &str)]) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let base = sandbox.at("/run/hyprnux-store");
    let run = base.join(ID);
    for folder in ["db/sync", "cache"] {
        fs::create_dir_all(run.join(folder)).unwrap();
    }
    fs::set_permissions(&base, fs::Permissions::from_mode(0o755)).unwrap();
    for folder in ["", "db", "db/sync", "cache"] {
        fs::set_permissions(run.join(folder), fs::Permissions::from_mode(0o711)).unwrap();
    }
    for (name, text) in files {
        fs::write(run.join(name), text).unwrap();
        fs::set_permissions(run.join(name), fs::Permissions::from_mode(0o600)).unwrap();
    }
    run
}

/// The runner never writes a result it cannot stand behind: no run folder,
/// no plan, a plan it cannot read, or a result already there ends with exit
/// 1 and nothing written; pacman never runs. A keyring offer it cannot
/// rebuild is the fallback.
#[cfg(debug_assertions)]
#[test]
fn the_runner_writes_no_result_without_a_plan_it_can_rebuild() {
    let result = |sandbox: &Sandbox| sandbox.at(&format!("/run/hyprnux-store/{ID}.json"));

    let sandbox = Sandbox::new("runner-no-folder");
    let ran = sandbox.runner(&[ID]);
    assert_eq!(ran.code, Some(1), "{ran:?}");

    let sandbox = Sandbox::new("runner-no-plan");
    run_folder(&sandbox, &[]);
    let ran = sandbox.runner(&[ID]);
    assert_eq!(ran.code, Some(1), "{ran:?}");
    assert!(!result(&sandbox).exists());

    for (label, plan) in [
        ("garbage", "not json"),
        (
            "unknown",
            "{\"kind\":\"remove\",\"outcome\":\"{}\",\"local\":\"ab\"}",
        ),
        (
            "outcome",
            "{\"kind\":\"commit\",\"outcome\":\"{}\",\"local\":\"ab\"}",
        ),
    ] {
        let sandbox = Sandbox::new(&format!("runner-plan-{label}"));
        let run = run_folder(&sandbox, &[("plan", plan)]);
        let ran = sandbox.runner(&[ID]);
        assert_eq!(ran.code, Some(1), "{label}: {ran:?}");
        assert!(!result(&sandbox).exists(), "{label}");
        assert!(!run.join("plan").exists(), "{label}: the plan is read once");
        assert_eq!(sandbox.read_fake("pacman.log"), "", "{label}");
    }

    // A keyring offer it cannot rebuild ends as the plain fallback.
    let sandbox = Sandbox::new("runner-plan-offer");
    let run = run_folder(
        &sandbox,
        &[("plan", "{\"kind\":\"keyring\",\"offer\":\"{}\"}")],
    );
    let ran = sandbox.runner(&[ID]);
    assert_eq!(ran.code, Some(6), "{ran:?}");
    assert_eq!(
        fs::read_to_string(run.join("keyring.json")).unwrap(),
        "{\"t\":\"fallback\"}"
    );
    assert!(!result(&sandbox).exists());
    assert_eq!(sandbox.read_fake("pacman.log"), "");

    let sandbox = Sandbox::new("runner-ended");
    run_folder(
        &sandbox,
        &[("plan", "{\"kind\":\"keyring\",\"offer\":\"{}\"}")],
    );
    fs::write(result(&sandbox), "{}").unwrap();
    let ran = sandbox.runner(&[ID]);
    assert_eq!(ran.code, Some(1), "{ran:?}");
    assert_eq!(fs::read_to_string(result(&sandbox)).unwrap(), "{}");
}
