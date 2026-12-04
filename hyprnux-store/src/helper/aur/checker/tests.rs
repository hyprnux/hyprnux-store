use std::path::Path;
use std::time::Instant;

use serde_json::json;
use sha2::{Digest, Sha256};

use super::*;
use crate::aurcheck::answer::{Capped, Relation};
use crate::aurcheck::package::{check_package, Limits};
use crate::helper::aur::record::BuildRecord;
use crate::ident::Sha256Hex;
use crate::process::ExitKind;
use crate::test_support::Scratch;

const ID: &str = "0123456789abcdef0123456789abcdef";
const FILE: &str = "foo-1.0-1-x86_64.pkg.tar.zst";
const INSTALL: &[u8] = b"post_install() { echo hi; }\n";

fn id() -> TransactionId {
    ID.parse().unwrap()
}

fn sha(bytes: &[u8]) -> String {
    crate::hex::hex(&Sha256::digest(bytes))
}

fn protected() -> ProtectedList {
    ProtectedList::parse(include_bytes!(
        "../../../../data/helper/protected-packages.json"
    ))
    .unwrap()
}

/// A record of node `base` 1.0-1 building `names`, its first name's file
/// exported; the recipe holds a PKGBUILD and the reviewed `INSTALL`.
fn record(base: &str, names: &[&str]) -> BuildRecord {
    let value = json!({
        "uid": 1000,
        "time": 1,
        "nodes": [{
            "base": base,
            "version": "1.0-1",
            "pkgnames": names,
            "network": false,
            "recipe": [
                {"name": "PKGBUILD", "sha256": sha(b"PKGBUILD")},
                {"name": "foo.install", "sha256": sha(INSTALL)},
            ],
            "packages": [{
                "file": FILE,
                "name": names[0],
                "sha256": sha(b"x"),
                "size": 1,
                "install": "foo.install",
            }],
        }],
    });
    BuildRecord::parse(&serde_json::to_vec(&value).unwrap()).unwrap()
}

fn relations(items: &[&str]) -> Capped<Relation, { crate::aurcheck::answer::RELATIONS_MAX }> {
    Capped::new(
        items
            .iter()
            .map(|item| Relation::parse(item).unwrap())
            .collect(),
    )
    .unwrap()
}

fn answer(name: &str) -> PackageAnswer {
    PackageAnswer {
        pkgname: name.parse().unwrap(),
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

fn checked(
    answer: &PackageAnswer,
    record: &BuildRecord,
) -> Result<PackageSummary, Box<AurRefusal>> {
    let (node, package) = record.package(&FILE.parse().unwrap()).unwrap();
    check_answer(answer, node, package, &protected())
}

fn reason(result: Result<PackageSummary, Box<AurRefusal>>) -> (AurRefusalCode, Option<AurReason>) {
    let refusal = result.expect_err("refused");
    (refusal.code, refusal.detail.reason)
}

fn protected_by(result: Result<PackageSummary, Box<AurRefusal>>) -> (String, Route) {
    let refusal = result.expect_err("refused");
    assert_eq!(refusal.code, AurRefusalCode::Protected);
    (
        refusal.detail.name.unwrap().as_str().to_string(),
        refusal.detail.route.unwrap(),
    )
}

/// The unit's argv, byte for byte: section 9.7's properties in their
/// order, and the two read-only binds for `plan` only.
#[test]
fn the_checker_unit_argv_is_frozen() {
    let unit = CheckerUnit::new(&id(), 3, CheckerMode::Package).unwrap();
    let mut want: Vec<String> = [
        "/usr/bin/systemd-run",
        "--pipe",
        "--wait",
        "--collect",
        "--quiet",
        "--service-type=exec",
        "--unit=hyprnux-store-check-0123456789abcdef0123456789abcdef-3",
    ]
    .map(String::from)
    .into();
    for property in [
        "User=hyprnux-aurbuild",
        "Group=hyprnux-aurbuild",
        "NoNewPrivileges=yes",
        "CapabilityBoundingSet=",
        "PrivateNetwork=yes",
        "RestrictAddressFamilies=",
        "PrivateTmp=yes",
        "PrivateDevices=yes",
        "PrivateIPC=yes",
        "PrivateUsers=yes",
        "ProtectSystem=strict",
        "ProtectHome=yes",
        "ProtectProc=invisible",
        "ProcSubset=pid",
        "ProtectKernelTunables=yes",
        "ProtectKernelModules=yes",
        "ProtectKernelLogs=yes",
        "ProtectControlGroups=yes",
        "ProtectClock=yes",
        "ProtectHostname=yes",
        "RestrictNamespaces=yes",
        "LockPersonality=yes",
        "MemoryDenyWriteExecute=yes",
        "RestrictRealtime=yes",
        "RestrictSUIDSGID=yes",
        "SystemCallArchitectures=native",
        "SystemCallFilter=@system-service",
        "MemoryMax=1G",
        "TasksMax=16",
        "RuntimeMaxSec=120",
        "TemporaryFileSystem=/var/cache/hyprnux-store:ro",
        "TemporaryFileSystem=/run/hyprnux-store:ro",
    ] {
        want.push("-p".into());
        want.push(property.into());
    }
    let mut package = want.clone();
    package.push("/usr/lib/hyprnux-store/hyprnux-store-aurbuild-check".into());
    package.push("package".into());
    assert_eq!(unit.argv(), package);

    let plan = CheckerUnit::new(&id(), 3, CheckerMode::Plan).unwrap();
    let mut want_plan = want;
    for bind in [
        "BindReadOnlyPaths=/run/hyprnux-store/0123456789abcdef0123456789abcdef/db:/hyprnux/db",
        "BindReadOnlyPaths=/var/cache/hyprnux-store/built/0123456789abcdef0123456789abcdef:/hyprnux/built",
    ] {
        want_plan.push("-p".into());
        want_plan.push(bind.into());
    }
    want_plan.push("/usr/lib/hyprnux-store/hyprnux-store-aurbuild-check".into());
    want_plan.push("plan".into());
    assert_eq!(plan.argv(), want_plan);
    let account = crate::helper::aur::account::ACCOUNT;
    assert_eq!(
        PROPERTIES[..2],
        [format!("User={account}"), format!("Group={account}")]
    );
}

#[test]
fn the_runs_are_bounded_and_the_argv_checked_again() {
    assert!(CheckerUnit::new(&id(), CHECKER_RUNS_MAX - 1, CheckerMode::Plan).is_ok());
    assert_eq!(
        CheckerUnit::new(&id(), CHECKER_RUNS_MAX, CheckerMode::Package),
        Err(NotTheChecker)
    );
    let unit = CheckerUnit::new(&id(), 0, CheckerMode::Package).unwrap();
    assert_eq!(check_checker_argv(&unit), Ok(()));
    for at in 0..unit.args.len() {
        let mut tampered = unit.clone();
        tampered.args[at].push('x');
        assert_eq!(check_checker_argv(&tampered), Err(NotTheChecker), "{at}");
    }
    let mut shorter = unit.clone();
    shorter.args.remove(7);
    assert_eq!(check_checker_argv(&shorter), Err(NotTheChecker));
    let mut longer = unit;
    longer.args.push("--".into());
    assert_eq!(check_checker_argv(&longer), Err(NotTheChecker));
}

/// One 120 s limit: the runner's is the unit's own `RuntimeMaxSec`, and a
/// run past it is a refusal, `build_check`, `checker`.
#[test]
fn a_checker_run_has_one_limit_and_an_overrun_refuses() {
    let runtime_max = PROPERTIES
        .iter()
        .find_map(|property| property.strip_prefix("RuntimeMaxSec="))
        .unwrap();
    assert_eq!(runtime_max, "120");
    assert_eq!(CHECKER_LIMITS.timeout, Duration::from_secs(120));
    let refusal = checker_failed(
        "test",
        &crate::process::ExecError::TimedOut(crate::process::Program::SystemdRun),
    );
    assert_eq!(refusal.code, AurRefusalCode::BuildCheck);
    assert_eq!(refusal.detail.reason, Some(AurReason::Checker));
}

/// A sandbox with the committed `systemd-run` and `systemctl` stand-ins
/// (hard links: no test holds one open for writing) and `fake/`.
fn bench(label: &str) -> (Scratch, Exec) {
    let scratch = Scratch::new(label);
    let base = scratch.path();
    std::fs::create_dir_all(base.join("usr/bin")).unwrap();
    std::fs::create_dir(base.join("fake")).unwrap();
    for name in ["systemd-run", "systemctl"] {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(format!("fake-{name}"));
        crate::test_support::place_fixture(fixture, base.join("usr/bin").join(name));
    }
    let exec = Exec::stand_in(base);
    (scratch, exec)
}

/// The `systemctl` calls so far, one argv a line.
fn systemctl_calls(base: &Path) -> Vec<String> {
    std::fs::read_to_string(base.join("fake/systemctl.log"))
        .map(|log| {
            log.lines()
                .map(|line| line.trim_end().to_string())
                .collect()
        })
        .unwrap_or_default()
}

/// The two calls that settle run `k`'s service.
fn settled(k: u32) -> Vec<String> {
    let service = format!("hyprnux-store-check-{ID}-{k}.service");
    vec![
        format!("--no-ask-password stop -- {service}"),
        format!("is-active -- {service}"),
    ]
}

/// Only a stop that ends 0 or 5 (not loaded), then `inactive` or `failed`,
/// settles a run's service; anything else, or no `systemctl`, is
/// `Internal`.
#[test]
fn a_checker_service_is_settled_only_once_gone() {
    let unit = CheckerUnit::new(&id(), 3, CheckerMode::Package).unwrap();
    assert_eq!(
        unit.service(),
        format!("hyprnux-store-check-{ID}-3.service")
    );
    let cases = [
        (None, None, true),
        (Some("5"), None, true),
        (None, Some("failed"), true),
        (None, Some("active"), false),
        (None, Some("deactivating"), false),
        (Some("1"), None, false),
    ];
    for (stop_exit, state, passes) in cases {
        let (scratch, exec) = bench("checker-settle");
        let fake = scratch.path().join("fake");
        if let Some(exit) = stop_exit {
            std::fs::write(fake.join("systemctl.stop-exit"), exit).unwrap();
        }
        if let Some(state) = state {
            std::fs::write(fake.join("scope.state"), state).unwrap();
        }
        let ended = settle(&exec, &unit);
        let case = (stop_exit, state);
        if passes {
            assert_eq!(ended, Ok(()), "{case:?}");
        } else {
            assert!(matches!(ended, Err(CheckerError::Internal(_))), "{case:?}");
        }
        let mut calls = settled(3);
        if stop_exit == Some("1") {
            calls.truncate(1);
        }
        assert_eq!(systemctl_calls(scratch.path()), calls, "{case:?}");
    }
    assert!(matches!(
        settle(&Exec::Refuse, &unit),
        Err(CheckerError::Internal(_))
    ));
    let (scratch, _) = bench("checker-settle-missing");
    std::fs::remove_file(scratch.path().join("usr/bin/systemctl")).unwrap();
    assert!(matches!(
        settle(&Exec::stand_in(scratch.path()), &unit),
        Err(CheckerError::Internal(_))
    ));
}

/// A checker run's refusal, `build_check`, `checker`.
fn refused<T: std::fmt::Debug>(ran: Result<T, CheckerError>) {
    match ran {
        Err(CheckerError::Refused(refusal)) => {
            assert_eq!(refusal.code, AurRefusalCode::BuildCheck);
            assert_eq!(refusal.detail.reason, Some(AurReason::Checker));
        }
        other => panic!("not a refusal: {other:?}"),
    }
}

/// A run settles its service whatever its end, a failure or a timeout,
/// before its refusal; one that never started settles nothing; a service
/// still there is `Internal`.
#[test]
fn every_started_checker_run_is_settled() {
    let short = crate::process::Limits {
        timeout: Duration::from_millis(200),
        ..CHECKER_LIMITS
    };
    let run = |exec: &Exec, k: u32| {
        let unit = CheckerUnit::new(&id(), k, CheckerMode::Srcinfo).unwrap();
        run_unit(exec, &unit, memfd_with(b"").unwrap(), "test", short)
    };

    // Past its bound: killed, then settled, nothing it printed kept.
    let (scratch, exec) = bench("checker-run-overrun");
    let fake = scratch.path().join("fake");
    std::fs::write(fake.join("check-0.stdout"), "{\"partial\":").unwrap();
    std::fs::write(fake.join("check-0.sleep"), "30").unwrap();
    let started = Instant::now();
    refused(run(&exec, 0));
    assert!(started.elapsed() < Duration::from_secs(2));
    assert_eq!(systemctl_calls(scratch.path()), settled(0));

    // A failed run.
    let (scratch, exec) = bench("checker-run-failed");
    std::fs::write(scratch.path().join("fake/check-1.status"), "1").unwrap();
    let root = sandbox_root(scratch.path());
    let checked_for = RunFor {
        root: &root,
        build: &id(),
        subject: Subject::Node(0),
    };
    refused(run_srcinfo(&exec, &checked_for, &id(), 1, b"", "test"));
    assert_eq!(systemctl_calls(scratch.path()), settled(1));

    // Its service still there once it ended.
    std::fs::write(scratch.path().join("fake/scope.state"), "active").unwrap();
    assert!(matches!(
        run_srcinfo(&exec, &checked_for, &id(), 1, b"", "test"),
        Err(CheckerError::Internal(_))
    ));

    // Never started: no `systemd-run`.
    let (scratch, exec) = bench("checker-run-unstarted");
    std::fs::remove_file(scratch.path().join("usr/bin/systemd-run")).unwrap();
    refused(run(&exec, 2));
    assert_eq!(systemctl_calls(scratch.path()), Vec::<String>::new());
}

#[test]
fn the_modes_are_the_checker_s_own_words() {
    use crate::aurcheck::Mode;
    let ours = [
        CheckerMode::Srcinfo,
        CheckerMode::Package,
        CheckerMode::Plan,
    ];
    let words: Vec<&str> = ours.iter().map(|mode| mode.word()).collect();
    let theirs: Vec<&str> = Mode::ALL.iter().map(|mode| mode.word()).collect();
    assert_eq!(words, theirs);
}

#[test]
fn only_a_clean_exit_with_a_closed_answer_is_an_answer() {
    let line = serde_json::to_vec(&answer("foo")).unwrap();
    let output = |status, stdout: Vec<u8>| Output {
        status,
        stdout,
        stderr: Vec::new(),
        stderr_truncated: false,
    };
    assert_eq!(
        answer_of(&output(ExitKind::Code(0), line.clone())),
        Ok(answer("foo"))
    );
    assert_eq!(
        answer_of(&output(ExitKind::Code(3), line.clone())),
        Err(NoAnswer::Failed(ExitKind::Code(3)))
    );
    assert!(matches!(
        answer_of(&output(ExitKind::Signal(9), line.clone())),
        Err(NoAnswer::Failed(_))
    ));
    // An unknown key, two lines, a value past its type.
    let mut value: serde_json::Value = serde_json::from_slice(&line).unwrap();
    value["more"] = json!(1);
    assert_eq!(
        answer_of(&output(
            ExitKind::Code(0),
            serde_json::to_vec(&value).unwrap()
        )),
        Err(NoAnswer::Unreadable)
    );
    let mut twice = line.clone();
    twice.push(b'\n');
    twice.extend_from_slice(&line);
    assert_eq!(
        answer_of(&output(ExitKind::Code(0), twice)),
        Err(NoAnswer::Unreadable)
    );
    let mut value: serde_json::Value = serde_json::from_slice(&line).unwrap();
    value["pkgname"] = json!("../etc");
    assert_eq!(
        answer_of(&output(
            ExitKind::Code(0),
            serde_json::to_vec(&value).unwrap()
        )),
        Err(NoAnswer::Unreadable)
    );
    // Past the bound.
    let mut big = line;
    big.resize(ANSWER_MAX_BYTES + 1, b' ');
    assert_eq!(
        answer_of(&output(ExitKind::Code(0), big)),
        Err(NoAnswer::Unreadable)
    );
}

#[test]
fn the_plan_input_lists_the_files_in_order() {
    let files: Vec<PackageFileName> = [FILE, "foo-docs-1.0-1-any.pkg.tar.zst"]
        .map(|f| f.parse().unwrap())
        .into();
    assert_eq!(
        plan_input(&files),
        br#"{"files":["foo-1.0-1-x86_64.pkg.tar.zst","foo-docs-1.0-1-any.pkg.tar.zst"]}"#
    );
    let fd = memfd_with(&plan_input(&files)).unwrap();
    let mut read = Vec::new();
    std::io::Read::read_to_end(&mut std::fs::File::from(fd), &mut read).unwrap();
    // Written, not yet rewound: the runner reads it from its start.
    assert!(read.is_empty() || read == plan_input(&files));
}

#[test]
fn an_answer_that_matches_its_record_gives_its_summary() {
    let summary = checked(&answer("foo"), &record("foo", &["foo", "foo-docs"])).unwrap();
    assert_eq!(
        summary,
        PackageSummary {
            install_script: None,
            setid_entries: 1,
            outside_usr: 2,
            systemd_units: 3,
            pacman_hooks: 4,
            entries: 10,
        }
    );
    let mut any = answer("foo");
    any.arch = "any".parse().unwrap();
    assert!(checked(&any, &record("foo", &["foo"])).is_ok());
}

#[test]
fn an_answer_for_another_package_is_the_checker_s_failure() {
    let checker = (AurRefusalCode::BuildCheck, Some(AurReason::Checker));
    // Another name than the record's for the file.
    assert_eq!(
        reason(checked(
            &answer("foo-docs"),
            &record("foo", &["foo", "foo-docs"])
        )),
        checker
    );
    // A debug package.
    assert_eq!(
        reason(checked(
            &answer("foo-debug"),
            &record("foo", &["foo-debug"])
        )),
        checker
    );
    // Another base or version.
    let mut other = answer("foo");
    other.pkgbase = "bar".parse().unwrap();
    assert_eq!(reason(checked(&other, &record("foo", &["foo"]))), checker);
    let mut other = answer("foo");
    other.pkgver = "1.0-2".parse().unwrap();
    assert_eq!(reason(checked(&other, &record("foo", &["foo"]))), checker);
    // Another architecture.
    let mut other = answer("foo");
    other.arch = "aarch64".parse().unwrap();
    assert_eq!(
        reason(checked(&other, &record("foo", &["foo"]))),
        (AurRefusalCode::BuildCheck, Some(AurReason::Architecture))
    );
}

/// The protected list on each `.PKGINFO` route.
#[test]
fn a_protected_name_refuses_on_each_route() {
    let mut sudo = answer("sudo");
    sudo.pkgbase = "sudo".parse().unwrap();
    assert_eq!(
        protected_by(checked(&sudo, &record("sudo", &["sudo"]))),
        ("sudo".into(), Route::OtherRepository)
    );
    let cases = [
        ("provides", "glibc=2.40", Route::OtherRepository),
        ("conflicts", "pacman", Route::Conflict),
        ("replaces", "systemd<300", Route::Replacement),
    ];
    for (field, relation, route) in cases {
        let mut lying = answer("foo");
        let list = relations(&["bar", relation]);
        match field {
            "provides" => lying.provides = list,
            "conflicts" => lying.conflicts = list,
            _ => lying.replaces = list,
        }
        let name = relation.split(['<', '=']).next().unwrap();
        assert_eq!(
            protected_by(checked(&lying, &record("foo", &["foo"]))),
            (name.to_string(), route),
            "{field}"
        );
        // The same, after `confirm`.
        assert!(protected_in(&lying, &protected()).is_err());
    }
    // A depend on a protected package is no route.
    let mut depends = answer("foo");
    depends.depends = relations(&["glibc", "pacman>=7"]);
    assert!(checked(&depends, &record("foo", &["foo"])).is_ok());
    // A soname relation names no package.
    let mut soname = answer("foo");
    soname.provides = relations(&["libfoo.so=1-64"]);
    assert!(checked(&soname, &record("foo", &["foo"])).is_ok());
}

/// The `.INSTALL` the checker hashed from a real package must be one of the
/// reviewed recipe files, byte for byte.
#[test]
fn the_install_script_must_be_a_reviewed_file() {
    let package = |install: &[u8]| {
        let pkginfo = "pkgname = foo\npkgbase = foo\npkgver = 1.0-1\narch = x86_64\n";
        let mut builder = tar::Builder::new(Vec::new());
        for (path, data) in [
            (".PKGINFO", pkginfo.as_bytes()),
            (".INSTALL", install),
            ("usr/bin/foo", b"\x7fELF".as_slice()),
        ] {
            // POSIX ustar, as makepkg's bsdtar writes: a GNU header refuses.
            let mut header = tar::Header::new_ustar();
            header.set_path(path).unwrap();
            header.set_size(data.len() as u64);
            header.set_mode(0o644);
            header.set_entry_type(tar::EntryType::Regular);
            header.set_cksum();
            builder.append(&header, data).unwrap();
        }
        let tar = builder.into_inner().unwrap();
        ruzstd::encoding::compress_to_vec(
            tar.as_slice(),
            ruzstd::encoding::CompressionLevel::Fastest,
        )
    };
    let reviewed = check_package(&package(INSTALL)[..], Limits::default()).unwrap();
    assert_eq!(
        reviewed.install_script.map(Sha256Hex::to_hex),
        Some(sha(INSTALL))
    );
    let summary = checked(&reviewed, &record("foo", &["foo"])).unwrap();
    assert_eq!(summary.install_script, reviewed.install_script);

    let changed = check_package(
        &package(b"post_install() { rm -rf /; }\n")[..],
        Limits::default(),
    )
    .unwrap();
    assert_eq!(
        reason(checked(&changed, &record("foo", &["foo"]))),
        (
            AurRefusalCode::BuildCheck,
            Some(AurReason::InstallScriptUnreviewed)
        )
    );
}

/// The `.INSTALL` must be exactly the file the `.SRCINFO`'s `install`
/// names for its package: the same bytes as another reviewed file (here
/// the `PKGBUILD`, which the review never labelled as what runs as root)
/// refuse, and so does any `.INSTALL` of a package with no `install`.
#[test]
fn the_install_script_is_the_file_its_install_names_and_no_other() {
    let record = record("foo", &["foo"]);
    let mut named = answer("foo");
    named.install_script = Some(Sha256Hex::from_bytes(Sha256::digest(INSTALL).into()));
    assert!(checked(&named, &record).is_ok());

    let mut other_file = answer("foo");
    other_file.install_script = Some(Sha256Hex::from_bytes(Sha256::digest(b"PKGBUILD").into()));
    assert_eq!(
        reason(checked(&other_file, &record)),
        (
            AurRefusalCode::BuildCheck,
            Some(AurReason::InstallScriptUnreviewed)
        )
    );

    let mut value = serde_json::to_value(&record).unwrap();
    value["nodes"][0]["packages"][0]["install"] = json!(null);
    let unnamed = BuildRecord::parse(&serde_json::to_vec(&value).unwrap()).unwrap();
    assert_eq!(
        reason(checked(&named, &unnamed)),
        (
            AurRefusalCode::BuildCheck,
            Some(AurReason::InstallScriptUnreviewed)
        )
    );
    // Named, but another reviewed file than the one it holds.
    value["nodes"][0]["packages"][0]["install"] = json!("PKGBUILD");
    let misnamed = BuildRecord::parse(&serde_json::to_vec(&value).unwrap()).unwrap();
    assert_eq!(
        reason(checked(&named, &misnamed)),
        (
            AurRefusalCode::BuildCheck,
            Some(AurReason::InstallScriptUnreviewed)
        )
    );
}

/// The unit's address-family filter is exactly `RestrictAddressFamilies=`:
/// an empty allow-list, which denies every family. `systemd-run -p`
/// refuses `none` (only a unit file takes it, so no unit would start), and
/// a list of families would allow them.
#[test]
fn the_checker_unit_denies_every_address_family() {
    let families: Vec<&str> = PROPERTIES
        .iter()
        .filter(|property| property.starts_with("RestrictAddressFamilies"))
        .copied()
        .collect();
    assert_eq!(families, ["RestrictAddressFamilies="]);
    for mode in [
        CheckerMode::Srcinfo,
        CheckerMode::Package,
        CheckerMode::Plan,
    ] {
        let unit = CheckerUnit::new(&id(), 0, mode).unwrap();
        let values: Vec<&str> = unit
            .args()
            .windows(2)
            .filter(|pair| pair[0] == "-p")
            .map(|pair| pair[1].as_str())
            .collect();
        assert_eq!(
            values.len(),
            PROPERTIES.len() + usize::from(mode == CheckerMode::Plan) * 2
        );
        assert!(values.contains(&"RestrictAddressFamilies="), "{mode:?}");
        for value in values {
            let (_, set) = value.split_once('=').unwrap();
            assert_ne!(set, "none", "{value}");
        }
    }
}

/// A run without an answer is told in closed words, by its exit alone:
/// systemd-run's own failure (1), the checker's own codes, a signal (255),
/// anything else systemd ended it with; only the checker's sandbox exit
/// is `checker_sandbox`.
#[test]
fn a_run_without_an_answer_is_told_in_closed_words() {
    let cases = [
        (
            NoAnswer::Failed(ExitKind::Code(1)),
            "systemd-run refused the unit (rc 1)",
            AurReason::Checker,
        ),
        (
            NoAnswer::Failed(ExitKind::Code(3)),
            "the checker ended with code 3",
            AurReason::Checker,
        ),
        (
            NoAnswer::Failed(ExitKind::Code(6)),
            "the checker ended with code 6",
            AurReason::Checker,
        ),
        (
            NoAnswer::Failed(ExitKind::Code(7)),
            "the checker ended with code 7",
            AurReason::CheckerSandbox,
        ),
        (
            NoAnswer::Failed(ExitKind::Code(226)),
            "the unit ended with rc 226",
            AurReason::Checker,
        ),
        (
            NoAnswer::Failed(ExitKind::Code(255)),
            "the checker was killed by a signal (rc 255)",
            AurReason::Checker,
        ),
        (
            NoAnswer::Failed(ExitKind::Signal(9)),
            "systemd-run killed by signal 9",
            AurReason::Checker,
        ),
        (
            NoAnswer::Unreadable,
            "its answer does not read",
            AurReason::Checker,
        ),
    ];
    for (why, said, reason) in cases {
        assert_eq!(why.to_string(), said);
        assert_eq!(why.reason(), reason, "{said}");
    }
    assert_eq!(SANDBOX_EXIT, 7);
    let output = Output {
        status: ExitKind::Code(SANDBOX_EXIT),
        stdout: Vec::new(),
        stderr: b"anything".to_vec(),
        stderr_truncated: false,
    };
    assert_eq!(
        srcinfo_answer_of(&output).map_err(|why| why.reason()),
        Err(AurReason::CheckerSandbox)
    );
    assert_eq!(
        answer_of(&output).map_err(|why| why.reason()),
        Err(AurReason::CheckerSandbox)
    );
}

/// Every control character but `\n` and `\t` goes (C0, DEL, C1, so every
/// escape sequence's `ESC`), invalid UTF-8 becomes U+FFFD, and the rest
/// is kept as it was.
#[test]
fn the_kept_stderr_holds_no_control_character() {
    assert_eq!(
        diagnosis::sanitised(b"a\x1b[31mred\x1b[0m\x07\x00\x7f\r\n\tb\xff\xfe c\xc3\xa9"),
        "a[31mred[0m\n\tb\u{fffd}\u{fffd} c\u{e9}"
    );
    // C1, as UTF-8: NEL and CSI.
    assert_eq!(
        diagnosis::sanitised("x\u{85}y\u{9b}2Jz".as_bytes()),
        "xy2Jz"
    );
    // A character cut in two at the capture's bound.
    assert_eq!(diagnosis::sanitised(b"ok\xc3"), "ok\u{fffd}");
    for byte in 0..=u8::MAX {
        let kept = diagnosis::sanitised(&[byte]);
        assert!(
            kept.chars()
                .all(|c| !c.is_control() || c == '\n' || c == '\t'),
            "{byte:#x}"
        );
    }
}

/// The file is at most 64 KiB, header and marker included: a longer
/// stderr is cut on a character boundary and says so, as does one already
/// cut when it was read.
#[test]
fn the_kept_stderr_is_bounded() {
    let unit = CheckerUnit::new(&id(), 5, CheckerMode::Package).unwrap();
    let file: PackageFileName = FILE.parse().unwrap();
    let sandbox = Scratch::new("checker-diagnosis-header");
    let root = crate::helper::root::HelperRoot::sandbox(
        sandbox.path(),
        rustix::process::geteuid().as_raw(),
    )
    .unwrap();
    let run = RunFor {
        root: &root,
        build: &id(),
        subject: Subject::File(&file),
    };
    let header = diagnosis::header(&run, &unit, "the checker ended with code 3", 42);
    assert_eq!(
        header,
        format!(
            "hyprnux-store: a checker run without an answer\nbuild: {ID}\nfile: {FILE}\n\
             unit: hyprnux-store-check-{ID}-5.service\nmode: package\n\
             ended: the checker ended with code 3\ntime: 42\n--- its stderr (untrusted) ---\n"
        )
    );

    let whole = diagnosis::contents(&header, b"short\n", false);
    assert_eq!(whole, format!("{header}short\n").into_bytes());
    let cut_when_read = diagnosis::contents(&header, b"short\n", true);
    assert_eq!(
        cut_when_read,
        format!("{header}short\n{}", diagnosis::CUT).into_bytes()
    );

    // Two-byte characters, so a cut may fall inside one.
    for extra in 0..4 {
        let long = "\u{e9}".repeat(diagnosis::FILE_MAX / 2 + extra);
        let kept = diagnosis::contents(&header, long.as_bytes(), false);
        assert!(kept.len() <= diagnosis::FILE_MAX, "{extra}");
        assert!(kept.len() >= diagnosis::FILE_MAX - 1, "{extra}");
        let text = String::from_utf8(kept).expect("cut on a character boundary");
        assert!(text.starts_with(&header));
        assert!(text.ends_with(diagnosis::CUT));
    }
    // A stderr that just fits is whole.
    let fits = "x".repeat(diagnosis::FILE_MAX - header.len());
    assert_eq!(
        diagnosis::contents(&header, fits.as_bytes(), false).len(),
        diagnosis::FILE_MAX
    );
    assert!(
        !String::from_utf8(diagnosis::contents(&header, fits.as_bytes(), false))
            .unwrap()
            .ends_with(diagnosis::CUT)
    );
}

/// `<base>/var/lib/hyprnux-store/aurbuild`, each level 0755 but the last,
/// 0700: what B2 makes.
/// Format characters go too: bidi overrides and isolates, which would
/// show a line other than the one it holds, zero-width spaces and joiners,
/// the BOM, the soft hyphen and tags. Visible text, `\n` and `\t` stay.
#[test]
fn the_kept_stderr_holds_no_format_character() {
    assert_eq!(
        diagnosis::sanitised("error: \u{202E}gnp.exe\u{202C} done\n".as_bytes()),
        "error: gnp.exe done\n"
    );
    assert_eq!(
        diagnosis::sanitised("\u{2066}a\u{2067}b\u{2068}c\u{2069}\u{200E}\u{200F}".as_bytes()),
        "abc"
    );
    assert_eq!(
        diagnosis::sanitised(
            "z\u{200B}w\u{200C}s\u{200D}j\u{2060}\u{FEFF}\u{AD}\u{E0041}\u{E007F}!".as_bytes()
        ),
        "zwsj!"
    );
    // Visible text of any script, emoji sequences' visible parts, and the
    // two kept controls.
    assert_eq!(
        diagnosis::sanitised("caf\u{e9} \u{627}\u{644} \u{1F600}\t\n".as_bytes()),
        "caf\u{e9} \u{627}\u{644} \u{1F600}\t\n"
    );
    for c in ('\u{0}'..='\u{2FFFF}').chain('\u{E0000}'..='\u{E0FFF}') {
        let mut bytes = [0; 4];
        let kept = diagnosis::sanitised(c.encode_utf8(&mut bytes).as_bytes());
        assert!(
            kept.chars()
                .all(|k| !diagnosis::is_format(k) && (!k.is_control() || k == '\n' || k == '\t')),
            "U+{:04X}",
            c as u32
        );
    }
}

/// The table is Settings', range for range: Unicode 16.0's
/// category Cf. Pinned here so a change to one is a change to both.
#[test]
fn the_format_characters_are_settings_cf_table() {
    let pinned: [(u32, u32); 21] = [
        (0xAD, 0xAD),
        (0x600, 0x605),
        (0x61C, 0x61C),
        (0x6DD, 0x6DD),
        (0x70F, 0x70F),
        (0x890, 0x891),
        (0x8E2, 0x8E2),
        (0x180E, 0x180E),
        (0x200B, 0x200F),
        (0x202A, 0x202E),
        (0x2060, 0x2064),
        (0x2066, 0x206F),
        (0xFEFF, 0xFEFF),
        (0xFFF9, 0xFFFB),
        (0x110BD, 0x110BD),
        (0x110CD, 0x110CD),
        (0x13430, 0x1343F),
        (0x1BCA0, 0x1BCA3),
        (0x1D173, 0x1D17A),
        (0xE0001, 0xE0001),
        (0xE0020, 0xE007F),
    ];
    let table: Vec<(u32, u32)> = diagnosis::FORMAT_CHARS
        .iter()
        .map(|range| (*range.start() as u32, *range.end() as u32))
        .collect();
    assert_eq!(table, pinned);
    for c in [
        'a',
        '\u{e9}',
        ' ',
        '\u{200A}',
        '\u{2010}',
        '\u{2065}',
        '\u{FEFE}',
        '\u{1F600}',
    ] {
        assert!(!diagnosis::is_format(c), "U+{:04X}", c as u32);
    }
}

fn diagnosis_folder(label: &str) -> (Scratch, std::path::PathBuf) {
    use std::os::unix::fs::PermissionsExt;
    let scratch = Scratch::new(label);
    let folder = scratch.path().join("var/lib/hyprnux-store/aurbuild");
    std::fs::create_dir_all(&folder).unwrap();
    for dir in ["var", "var/lib", "var/lib/hyprnux-store"] {
        std::fs::set_permissions(
            scratch.path().join(dir),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
    }
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700)).unwrap();
    (scratch, folder)
}

fn sandbox_root(base: &Path) -> crate::helper::root::HelperRoot {
    crate::helper::root::HelperRoot::sandbox(base, rustix::process::geteuid().as_raw()).unwrap()
}

fn entries(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

/// In a folder held to its rules, the file is replaced whole: a regular
/// file 0600, whatever the umask, and no temporary file left. A link at
/// its name is replaced, never followed: the link's target is untouched.
#[test]
fn the_kept_stderr_replaces_the_name_and_never_follows_a_link() {
    use std::os::unix::fs::PermissionsExt;
    let (scratch, folder) = diagnosis_folder("checker-diagnosis-keep");
    let root = sandbox_root(scratch.path());
    let kept = folder.join(diagnosis::FILE);

    diagnosis::keep(&root, b"first\n").unwrap();
    let meta = std::fs::symlink_metadata(&kept).unwrap();
    assert!(meta.file_type().is_file());
    assert_eq!(meta.permissions().mode() & 0o7777, 0o600);
    assert_eq!(std::fs::read(&kept).unwrap(), b"first\n");
    diagnosis::keep(&root, b"second\n").unwrap();
    assert_eq!(std::fs::read(&kept).unwrap(), b"second\n");
    assert_eq!(entries(&folder), [diagnosis::FILE]);

    let victim = scratch.path().join("victim");
    std::fs::write(&victim, b"untouched").unwrap();
    std::fs::remove_file(&kept).unwrap();
    std::os::unix::fs::symlink(&victim, &kept).unwrap();
    diagnosis::keep(&root, b"third\n").unwrap();
    assert_eq!(std::fs::read(&victim).unwrap(), b"untouched");
    let meta = std::fs::symlink_metadata(&kept).unwrap();
    assert!(meta.file_type().is_file());
    assert_eq!(meta.permissions().mode() & 0o7777, 0o600);
    assert_eq!(std::fs::read(&kept).unwrap(), b"third\n");
    assert_eq!(entries(&folder), [diagnosis::FILE]);

    // A folder at its name: the rename fails, and nothing is left.
    std::fs::remove_file(&kept).unwrap();
    std::fs::create_dir(&kept).unwrap();
    assert!(diagnosis::keep(&root, b"fourth\n").is_err());
    assert_eq!(entries(&folder), [diagnosis::FILE]);
    assert!(std::fs::symlink_metadata(&kept).unwrap().is_dir());
}

/// A temporary file a killed helper left (its exact name, a regular file,
/// written [`diagnosis::STALE_AFTER`] ago) is swept before the next one is
/// made; another helper's live one, newer, stays. A link of that name is
/// never followed (its old target is untouched) and stays, as does
/// anything named otherwise or that is not a regular file.
#[test]
fn the_kept_stderr_sweeps_stale_temporary_files_and_follows_no_link() {
    let (scratch, folder) = diagnosis_folder("checker-diagnosis-sweep");
    let root = sandbox_root(scratch.path());
    let old = |path: &Path| {
        let then = std::time::SystemTime::now() - diagnosis::STALE_AFTER - Duration::from_secs(60);
        std::fs::File::options()
            .write(true)
            .open(path)
            .and_then(|file| file.set_modified(then))
            .unwrap();
    };
    let id = "0123456789abcdef0123456789abcdef";
    let stale = format!(".{}.{id}.tmp", diagnosis::FILE);
    std::fs::write(folder.join(&stale), b"left by a killed helper").unwrap();
    old(&folder.join(&stale));
    // Another helper's, being written.
    let live = format!(".{}.{}.tmp", diagnosis::FILE, "d".repeat(32));
    std::fs::write(folder.join(&live), b"being written").unwrap();
    // A link of a temporary file's name, to an old file outside the folder.
    let victim = scratch.path().join("victim");
    std::fs::write(&victim, b"untouched").unwrap();
    old(&victim);
    let linked = format!(".{}.{}.tmp", diagnosis::FILE, "f".repeat(32));
    std::os::unix::fs::symlink(&victim, folder.join(&linked)).unwrap();
    // A folder of that name, and regular files named otherwise.
    let folder_named = format!(".{}.{}.tmp", diagnosis::FILE, "e".repeat(32));
    std::fs::create_dir(folder.join(&folder_named)).unwrap();
    let others = [
        format!(".{}.{}.tmp", diagnosis::FILE, "A".repeat(32)),
        format!(".{}.{}.tmp", diagnosis::FILE, "a".repeat(31)),
        format!(".{}.{}.tmp", diagnosis::FILE, "a".repeat(33)),
        format!(".{}.{id}.tmp.x", diagnosis::FILE),
        format!("{}.{id}.tmp", diagnosis::FILE),
        format!(".other.{id}.tmp"),
    ];
    for other in &others {
        std::fs::write(folder.join(other), b"kept").unwrap();
        old(&folder.join(other));
    }
    for name in [&stale, &live, &linked, &folder_named] {
        assert!(diagnosis::is_temp_name(name.as_bytes()), "{name}");
    }
    for other in &others {
        assert!(!diagnosis::is_temp_name(other.as_bytes()), "{other}");
    }

    diagnosis::keep(&root, b"fresh\n").unwrap();
    let mut left = vec![
        diagnosis::FILE.to_string(),
        live.clone(),
        linked.clone(),
        folder_named.clone(),
    ];
    left.extend(others.iter().cloned());
    left.sort();
    assert_eq!(entries(&folder), left);
    assert_eq!(std::fs::read(&victim).unwrap(), b"untouched");
    assert!(std::fs::symlink_metadata(folder.join(&linked))
        .unwrap()
        .file_type()
        .is_symlink());
    assert_eq!(
        std::fs::read(folder.join(diagnosis::FILE)).unwrap(),
        b"fresh\n"
    );
}

/// A folder that is missing, of another mode or owner, or reached through
/// a link at any level, gets nothing written.
#[test]
fn the_kept_stderr_needs_a_folder_held_to_its_rules() {
    use std::os::unix::fs::PermissionsExt;
    let refuses = |scratch: &Scratch, root: &crate::helper::root::HelperRoot, case: &str| {
        assert!(diagnosis::keep(root, b"x").is_err(), "{case}");
        let mut stack = vec![scratch.path().to_path_buf()];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).unwrap() {
                let entry = entry.unwrap();
                let name = entry.file_name().into_string().unwrap();
                assert!(!name.contains("checker-last"), "{case}: {name}");
                if entry.file_type().unwrap().is_dir() {
                    stack.push(entry.path());
                }
            }
        }
    };

    let scratch = Scratch::new("checker-diagnosis-missing");
    refuses(&scratch, &sandbox_root(scratch.path()), "missing");

    for mode in [0o750, 0o770, 0o701, 0o707, 0o755] {
        let (scratch, folder) = diagnosis_folder("checker-diagnosis-mode");
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(mode)).unwrap();
        refuses(
            &scratch,
            &sandbox_root(scratch.path()),
            &format!("{mode:o}"),
        );
    }

    // A parent with a group write bit.
    let (scratch, _) = diagnosis_folder("checker-diagnosis-parent");
    std::fs::set_permissions(
        scratch.path().join("var/lib"),
        std::fs::Permissions::from_mode(0o775),
    )
    .unwrap();
    refuses(&scratch, &sandbox_root(scratch.path()), "parent 0775");

    // Another owner than the root's (as uid 0 would see a user's folder).
    let (scratch, _) = diagnosis_folder("checker-diagnosis-owner");
    let euid = rustix::process::geteuid().as_raw();
    let other = crate::helper::root::HelperRoot::sandbox(scratch.path(), euid + 1).unwrap();
    refuses(&scratch, &other, "owner");

    // The folder a link to a conforming one.
    let (scratch, folder) = diagnosis_folder("checker-diagnosis-link");
    let real = scratch.path().join("real");
    std::fs::rename(&folder, &real).unwrap();
    std::os::unix::fs::symlink(&real, &folder).unwrap();
    refuses(&scratch, &sandbox_root(scratch.path()), "the folder a link");

    // A parent a link.
    let (scratch, _) = diagnosis_folder("checker-diagnosis-parent-link");
    let lib = scratch.path().join("var/lib");
    let moved = scratch.path().join("lib");
    std::fs::rename(&lib, &moved).unwrap();
    std::os::unix::fs::symlink(&moved, &lib).unwrap();
    refuses(&scratch, &sandbox_root(scratch.path()), "a parent a link");
}
