use super::*;
use crate::helper::aur::protocol::AurLockKey;
use crate::helper::protocol::{LockKey, Reason, RefusalCode, Route};

fn dump(options: &str) -> Vec<u8> {
    format!(
        "[options]\nArchitecture = x86_64\n{options}[core]\nServer = https://mirror.invalid/core\n"
    )
    .into_bytes()
}

#[test]
fn a_local_file_signature_that_is_not_required_lets_the_install_go_on() {
    for options in [
        "LocalFileSigLevel = PackageOptional\nLocalFileSigLevel = PackageTrustedOnly\n",
        "LocalFileSigLevel = Optional\n",
        "LocalFileSigLevel = PackageNever\n",
        "LocalFileSigLevel = Never\n",
        // The last check word wins; the database's does not decide it.
        "LocalFileSigLevel = PackageRequired\nLocalFileSigLevel = PackageOptional\n",
        "LocalFileSigLevel = PackageOptional\nLocalFileSigLevel = DatabaseRequired\n",
        "LocalFileSigLevel = Optional TrustAll\n",
    ] {
        assert!(!local_file_sig_required(&dump(options)), "{options}");
    }
}

#[test]
fn a_required_unknown_or_missing_local_file_level_refuses() {
    for options in [
        "LocalFileSigLevel = PackageRequired\nLocalFileSigLevel = PackageTrustedOnly\n",
        "LocalFileSigLevel = Required\n",
        "LocalFileSigLevel = PackageOptional\nLocalFileSigLevel = PackageRequired\n",
        // No check word for packages, an unknown token, another case, no
        // value, no line at all.
        "LocalFileSigLevel = PackageTrustedOnly\n",
        "LocalFileSigLevel = DatabaseOptional\n",
        "LocalFileSigLevel = Mostly\n",
        "LocalFileSigLevel = optional\n",
        "LocalFileSigLevel = PackageOptional Bogus\n",
        "LocalFileSigLevel\n",
        "",
        // Only `SigLevel` says optional: not the local file's.
        "SigLevel = Optional\n",
    ] {
        assert!(local_file_sig_required(&dump(options)), "{options}");
    }
    // A repository section's line is not `[options]`'.
    let text = "[options]\nArchitecture = x86_64\n[core]\nLocalFileSigLevel = Optional\n";
    assert!(local_file_sig_required(text.as_bytes()));
    assert!(local_file_sig_required(b"\xff"));
}

#[test]
fn a_protocol_1_refusal_is_said_in_aur_1_words() {
    let refusal = Refusal {
        code: RefusalCode::Protected,
        detail: Detail {
            name: Some("glibc".parse().unwrap()),
            route: Some(Route::Conflict),
            ..Detail::default()
        },
    };
    let aur = aur_refusal(refusal);
    assert_eq!(aur.code, AurRefusalCode::Protected);
    assert_eq!(aur.detail.name.unwrap().as_str(), "glibc");
    assert_eq!(aur.detail.route, Some(Route::Conflict));

    let policy = aur_refusal(Refusal {
        code: RefusalCode::Policy,
        detail: Detail {
            reason: Some(Reason::SourceOff),
            key: LockKey::new("sources.pacman.enabled"),
            ..Detail::default()
        },
    });
    assert_eq!(policy.code, AurRefusalCode::Policy);
    assert_eq!(policy.detail.reason, Some(AurReason::SourceOff));
    assert_eq!(policy.detail.key, Some(AurLockKey::PacmanEnabled));

    // Each shared code keeps its word.
    for code in AurRefusalCode::ALL {
        let Some(shared) = code.shared() else {
            continue;
        };
        let refusal = Refusal {
            code: shared,
            detail: Detail::default(),
        };
        assert_eq!(aur_refusal(refusal).code, code);
        assert_eq!(
            serde_json::to_value(code).unwrap(),
            serde_json::to_value(shared).unwrap()
        );
    }
}

#[test]
fn an_end_keeps_its_kind() {
    assert_eq!(AurEnd::from(End::Cancelled), AurEnd::Cancelled);
    assert_eq!(
        AurEnd::from(End::Internal("x".into())),
        AurEnd::Internal("x".into())
    );
}

/// What a killed helper left (a scope still loaded, a pasta recorded) is
/// swept when an install starts, with no build to come; and not while a
/// build holds the build lock.
#[test]
fn a_started_install_sweeps_what_a_killed_helper_left() {
    use crate::helper::aur::build::folders;
    use crate::helper::aur::build::step::BuildId;
    use crate::helper::aur::build::sweep::record_pasta;
    use crate::test_support::Scratch;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::process::ExitStatusExt;

    const LEFT: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const BUILT: &str = "cccccccccccccccccccccccccccccccc";
    let scratch = Scratch::new("aur-install-sweep");
    let base = scratch.path().join("root");
    let store = base.join("var/lib/hyprnux-store");
    for dir in [
        base.clone(),
        base.join("run"),
        base.join("var"),
        base.join("var/lib"),
        store.clone(),
        store.join("aurbuild"),
    ] {
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let euid = rustix::process::geteuid().as_raw();
    let root = HelperRoot::sandbox(&base, euid).unwrap();
    let systemctl = base.join("usr/bin/systemctl");
    std::fs::create_dir_all(systemctl.parent().unwrap()).unwrap();
    crate::test_support::place_fixture(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fake-systemctl"),
        &systemctl,
    );
    let fake = base.join("fake");
    std::fs::create_dir(&fake).unwrap();
    std::fs::write(
        fake.join("scopes.list"),
        format!("hyprnux-store-build-{LEFT}-build-0.scope loaded active running nspawn\n"),
    )
    .unwrap();
    let left_id = BuildId::new(LEFT.parse::<TransactionId>().unwrap()).unwrap();
    let left_run = RunBase::open(&root)
        .unwrap()
        .create(left_id.transaction())
        .unwrap();
    #[allow(clippy::disallowed_methods)] // a test's own process, killed by the test
    let mut pasta = std::process::Command::new("/usr/bin/sleep")
        .arg("30")
        .spawn()
        .unwrap();
    record_pasta(left_run.dir(), pasta.id()).unwrap();
    let record = base.join(format!("run/hyprnux-store/{LEFT}/pasta-{}", pasta.id()));
    assert!(record.exists());

    let exec = Exec::stand_in(&base);
    let protected = ProtectedList::parse(include_bytes!(
        "../../../../data/helper/protected-packages.json"
    ))
    .unwrap();
    let request: AurRequest =
        serde_json::from_str(r#"{"verb":"install_aur","scope":"system","assumed":{}}"#).unwrap();
    let ctx = Context {
        root: &root,
        exec: &exec,
        protected: &protected,
        request: &request,
        caller: euid,
        read_locks: &|| Ok(None),
        now: 0,
    };
    let run_install = || {
        let (mut signals, _writer) = Signals::by_hand().unwrap();
        let mut lines = LineReader::new(std::fs::File::open("/dev/null").unwrap());
        let mut out = Vec::new();
        let mut wire = Wire {
            lines: &mut lines,
            out: &mut out,
            signals: &mut signals,
        };
        // It goes no further than the build account, which the sandbox has
        // not.
        let exit = run(&ctx, &BUILT.parse().unwrap(), &[], &mut wire);
        assert_ne!(exit, Exit::Done);
    };
    let stopped = || {
        std::fs::read_to_string(fake.join("systemctl.log"))
            .unwrap_or_default()
            .lines()
            .any(|line| line.contains(&format!("stop -- hyprnux-store-build-{LEFT}-build-0.scope")))
    };

    // A build holds the lock (and its run folder): nothing is touched.
    let build_lock = folders::idle_lock(&root).unwrap();
    run_install();
    assert!(!stopped(), "a running build's scope was stopped");
    assert!(
        record.exists(),
        "a running build's pasta record was removed"
    );
    assert!(pasta.try_wait().unwrap().is_none(), "its pasta was killed");
    drop(build_lock);
    // Its run folder was held all along, as a live build's is; the install's
    // cleaning of the ended ones (which comes after the sweep) leaves it.
    drop(left_run);

    // None does: both are swept.
    run_install();
    assert!(stopped(), "the left scope was not stopped");
    assert_eq!(pasta.wait().unwrap().signal(), Some(libc::SIGKILL));
    assert!(!record.exists(), "the left pasta's record stayed");
}
