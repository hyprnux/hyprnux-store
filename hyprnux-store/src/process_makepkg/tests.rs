//! The local build on a sandbox: the committed `fake-makepkg` as the
//! stand-in, never the real program.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rustix::event::{eventfd, EventfdFlags};

use super::*;
use crate::process::{Call, CallClass, FixtureExec, Limits};
use crate::test_support::Scratch;

/// A sandbox with `fake-makepkg` as its `/usr/bin/makepkg`, a home, and a
/// recipe folder per base under `recipes/`.
struct Sandbox {
    scratch: Scratch,
}

impl Sandbox {
    fn new(label: &str) -> Self {
        let scratch = Scratch::new(label);
        let base = scratch.path();
        let bin = base.join("usr/bin");
        fs::create_dir_all(&bin).unwrap();
        // A hard link, so no test holds the stand-in open for writing.
        crate::test_support::place_fixture(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fake-makepkg"),
            bin.join("makepkg"),
        );
        for dir in ["fake", "home", "recipes", "pkg"] {
            fs::create_dir(base.join(dir)).unwrap();
        }
        Self { scratch }
    }

    fn base(&self) -> &Path {
        self.scratch.path()
    }

    fn exec(&self) -> Exec {
        Exec::stand_in(self.base())
    }

    /// A recipe folder named `base`, and the run of its build.
    fn run(&self, recipe: &str) -> MakepkgRun {
        let folder = self.base().join("recipes").join(recipe);
        fs::create_dir_all(&folder).unwrap();
        let pkgdest = self.base().join("pkg").join(recipe);
        fs::create_dir_all(&pkgdest).unwrap();
        MakepkgRun::new(&folder, &pkgdest, &self.base().join("home")).unwrap()
    }

    fn log(&self) -> String {
        fs::read_to_string(self.base().join("fake/makepkg.log")).unwrap_or_default()
    }

    /// What the scenario makes for `recipe`: a file of `bytes`.
    fn makes(&self, recipe: &str, file: &str, bytes: &[u8]) {
        let dir = self.base().join("fake/packages").join(recipe);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(file), bytes).unwrap();
    }

    fn scenario(&self, name: &str, recipe: &str) {
        fs::write(self.base().join("fake").join(name), format!("{recipe}\n")).unwrap();
    }
}

fn run_it(sandbox: &Sandbox, recipe: &str) -> (Result<MakepkgOutput, ExecError>, Vec<String>) {
    let run = sandbox.run(recipe);
    let mut lines = Vec::new();
    let result = sandbox
        .exec()
        .makepkg(&run, None, &mut |line| lines.push(line.to_string()));
    (result, lines)
}

#[test]
fn a_build_runs_as_the_user_with_the_exact_argv_and_variables() {
    let sandbox = Sandbox::new("makepkg-argv");
    let (result, _) = run_it(&sandbox, "foo");
    let output = result.unwrap();
    assert_eq!(output.end, MakepkgEnd::Exited(ExitKind::Code(0)));
    let log = sandbox.log();
    let euid = rustix::process::geteuid().as_raw();
    assert_ne!(euid, 0, "the tests do not run as root");
    assert!(
        log.contains("argv=--noconfirm --noprogressbar --nocheck --cleanbuild -f\n"),
        "{log}"
    );
    assert!(log.contains(&format!("uid={euid}\n")), "{log}");
    let folder = sandbox.base().join("recipes/foo");
    assert!(
        log.contains(&format!("cwd={}\n", folder.display())),
        "{log}"
    );
    assert!(
        log.contains(&format!("HOME={}\n", sandbox.base().join("home").display())),
        "{log}"
    );
    assert!(
        log.contains(&format!(
            "PKGDEST={}\n",
            sandbox.base().join("pkg/foo").display()
        )),
        "{log}"
    );
    assert!(log.contains("PKGEXT=.pkg.tar.zst\n"), "{log}");
    // Nothing of the app's own environment reaches the build.
    let env = log
        .lines()
        .find_map(|line| line.strip_prefix("env="))
        .unwrap();
    let names: Vec<&str> = env
        .split(' ')
        .filter_map(|pair| pair.split_once('=').map(|(name, _)| name))
        .collect();
    let allowed = [
        "HOME", "LC_ALL", "PATH", "PKGDEST", "PKGEXT", "PWD", "SHLVL", "_", "OLDPWD",
    ];
    for name in &names {
        assert!(allowed.contains(name), "{name} in {env}");
    }
    assert!(env.contains("PATH=/usr/bin "), "{env}");
}

#[test]
fn the_argv_never_asks_for_root_or_an_install() {
    for forbidden in [
        "-s",
        "--syncdeps",
        "-i",
        "--install",
        "-r",
        "--rmdeps",
        "-C",
    ] {
        assert!(!MAKEPKG_ARGS.contains(&forbidden), "{forbidden}");
    }
    assert_eq!(
        MAKEPKG_ARGS,
        [
            "--noconfirm",
            "--noprogressbar",
            "--nocheck",
            "--cleanbuild",
            "-f"
        ]
    );
    assert_eq!(Program::Makepkg.path(), "/usr/bin/makepkg");
    assert!(!Program::Makepkg.is_local_read());
}

#[test]
fn the_packages_land_in_pkgdest_and_the_output_comes_as_lines() {
    let sandbox = Sandbox::new("makepkg-output");
    sandbox.makes("foo", "foo-1.0-1-x86_64.pkg.tar.zst", b"package bytes");
    let (result, lines) = run_it(&sandbox, "foo");
    assert_eq!(result.unwrap().end, MakepkgEnd::Exited(ExitKind::Code(0)));
    let made = sandbox.base().join("pkg/foo/foo-1.0-1-x86_64.pkg.tar.zst");
    assert_eq!(fs::read(made).unwrap(), b"package bytes");
    assert_eq!(
        lines,
        ["==> Making package: foo", "==> Finished making: foo"]
    );
}

#[test]
fn a_failed_build_keeps_what_it_said_last() {
    let sandbox = Sandbox::new("makepkg-failed");
    sandbox.scenario("makepkg.fail", "foo");
    let (result, lines) = run_it(&sandbox, "foo");
    let output = result.unwrap();
    assert_eq!(output.end, MakepkgEnd::Exited(ExitKind::Code(4)));
    assert!(output.tail.contains("ERROR: a failure"), "{}", output.tail);
    assert!(lines.iter().any(|line| line == "ERROR: a failure"));
}

#[test]
fn the_tail_is_bounded() {
    let mut tail = Tail::default();
    let line = vec![b'x'; 1000];
    for _ in 0..100 {
        tail.push(&line);
    }
    assert!(tail.text().len() <= TAIL_MAX);
    assert!(tail.text().ends_with("x\n"));
}

#[test]
fn a_cancel_kills_the_build_and_says_so() {
    let sandbox = Sandbox::new("makepkg-cancel");
    sandbox.scenario("makepkg.hang", "foo");
    let cancel = eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK).unwrap();
    rustix::io::write(&cancel, &1u64.to_ne_bytes()).unwrap();
    let run = sandbox.run("foo");
    let started = Instant::now();
    let output = sandbox
        .exec()
        .makepkg(&run, Some(std::os::fd::AsFd::as_fd(&cancel)), &mut |_| {})
        .unwrap();
    assert_eq!(output.end, MakepkgEnd::Cancelled);
    assert!(started.elapsed() < Duration::from_secs(30));
}

/// A daemon the build leaves behind holds the output pipes open: the run
/// ends when `makepkg` does, with what it said, and the daemon is killed.
#[test]
fn a_daemon_left_by_the_build_does_not_hold_the_run() {
    let sandbox = Sandbox::new("makepkg-daemon");
    sandbox.scenario("makepkg.daemon", "foo");
    let started = Instant::now();
    let (result, lines) = run_it(&sandbox, "foo");
    let output = result.unwrap();
    assert!(
        matches!(output.end, MakepkgEnd::Exited(kind) if kind.is_success()),
        "{:?}",
        output.end
    );
    assert!(lines.iter().any(|line| line.contains("Finished making")));
    assert!(started.elapsed() < Duration::from_secs(30));
}

#[test]
fn a_build_past_its_deadline_is_killed() {
    let sandbox = Sandbox::new("makepkg-deadline");
    sandbox.scenario("makepkg.hang", "foo");
    let run = sandbox.run("foo");
    let path = sandbox.base().join("usr/bin/makepkg");
    let started = Instant::now();
    let result = run_makepkg(&path, &run, None, Duration::from_millis(400), &mut |_| {});
    assert_eq!(result, Err(ExecError::TimedOut(Program::Makepkg)));
    assert!(started.elapsed() < Duration::from_secs(30));
}

#[test]
fn only_the_real_runner_and_the_stand_in_start_a_build() {
    let sandbox = Sandbox::new("makepkg-refuse");
    let run = sandbox.run("foo");
    for exec in [Exec::Refuse, FixtureExec::new().into_exec()] {
        match exec.makepkg(&run, None, &mut |_| {}) {
            Err(ExecError::Refused(_)) => {}
            other => panic!("{other:?}"),
        }
    }
    assert!(sandbox.log().is_empty(), "nothing started");
}

#[test]
fn a_stand_in_that_cannot_apply_refuses_and_the_real_program_never_runs() {
    let sandbox = Sandbox::new("makepkg-no-stand-in");
    let run = sandbox.run("foo");
    fs::remove_file(sandbox.base().join("usr/bin/makepkg")).unwrap();
    match sandbox.exec().makepkg(&run, None, &mut |_| {}) {
        Err(ExecError::Refused(why)) => assert!(why.contains("is missing"), "{why}"),
        other => panic!("{other:?}"),
    }
    // Not executable: refused too.
    let path = sandbox.base().join("usr/bin/makepkg");
    fs::write(&path, "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(matches!(
        sandbox.exec().makepkg(&run, None, &mut |_| {}),
        Err(ExecError::Refused(_))
    ));
}

#[test]
fn a_build_is_never_a_call() {
    let sandbox = Sandbox::new("makepkg-not-a-call");
    let call = Call {
        program: Program::Makepkg,
        args: &["-s"],
        class: CallClass::LocalRead,
        limits: Limits {
            timeout: Duration::from_secs(1),
            stdout_max: 1024,
            stderr_max: 1024,
        },
    };
    assert!(matches!(
        sandbox.exec().run(&call),
        Err(ExecError::Refused(_))
    ));
}

#[test]
fn a_run_takes_plain_absolute_paths_only() {
    let ok = Path::new("/a/b");
    for bad in ["relative", "/a/../b", "/a/./b", "", "/"] {
        let bad = PathBuf::from(bad);
        for run in [
            MakepkgRun::new(&bad, ok, ok),
            MakepkgRun::new(ok, &bad, ok),
            MakepkgRun::new(ok, ok, &bad),
        ] {
            assert_eq!(run, Err(MakepkgRefused::Path(bad.clone())), "{bad:?}");
        }
    }
    let run =
        MakepkgRun::new(Path::new("/c/foo"), Path::new("/p/1"), Path::new("/home/u")).unwrap();
    assert_eq!(
        run.shown(),
        "cd /c/foo && PKGDEST=/p/1 /usr/bin/makepkg --noconfirm --noprogressbar --nocheck --cleanbuild -f"
    );
}
