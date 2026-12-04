//! The checker's `plan` mode (`docs/privileged-helper.md` section 9.7):
//! the install's file names on stdin ([`PlanInput`]), each parsed again as
//! a [`PackageFileName`](crate::ident::PackageFileName), then
//! `pacman --dbpath /hyprnux/db --logfile /dev/null -Up --print-format
//! '%r/%n %v' -- /hyprnux/built/<file>…` ([`CheckerPlan`]) in place of the
//! checker: an `exec`, so root reads pacman's own stdout, stderr and exit
//! through `systemd-run --pipe` and parses the lines with the guard's
//! existing plan parser. pacman's print mode takes no lock and needs no
//! root; the unit runs it as `hyprnux-aurbuild` on read-only binds.
//!
//! The program run is `/usr/bin/pacman` in a release build only. A debug
//! build runs `<HYPRNUX_STORE_ROOT>/usr/bin/pacman` when that variable names
//! a sandbox and the stand-in passes its checks, and otherwise refuses: it
//! never runs the real pacman in a stand-in's place.

use std::ffi::OsString;
use std::path::PathBuf;

use super::answer::{PlanInput, PLAN_INPUT_MAX_BYTES};
use crate::backend::pacman::argv::{Argv, CheckerPlan};
use crate::seam::{real_decision, RealDecision};

/// Why plan mode ran nothing.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PlanRefused {
    #[error("the file list on stdin cannot be read")]
    Input,
    #[error("no file, or the same file twice")]
    Files,
    #[error("{0}")]
    Seam(String),
    #[error("pacman did not start: {0:?}")]
    Exec(std::io::ErrorKind),
}

/// The argv for the file list `input` (at most [`PLAN_INPUT_MAX_BYTES`]).
pub fn plan_argv(input: &[u8]) -> Result<Argv, PlanRefused> {
    if input.len() > PLAN_INPUT_MAX_BYTES {
        return Err(PlanRefused::Input);
    }
    let text = input.strip_suffix(b"\n").unwrap_or(input);
    let parsed: PlanInput = serde_json::from_slice(text).map_err(|_| PlanRefused::Input)?;
    let files = parsed.files.as_slice().to_vec();
    let distinct = files
        .iter()
        .enumerate()
        .all(|(at, file)| !files[..at].contains(file));
    if files.is_empty() || !distinct {
        return Err(PlanRefused::Files);
    }
    Ok(CheckerPlan::new(files).argv())
}

/// The program to `exec` for `argv`'s pacman, as the module says.
pub fn program(sandbox: Option<PathBuf>) -> Result<PathBuf, PlanRefused> {
    match real_decision(cfg!(test), cfg!(debug_assertions)) {
        RealDecision::Real => Ok(PathBuf::from(crate::backend::pacman::argv::PACMAN)),
        RealDecision::Refuse => {
            #[cfg(any(test, debug_assertions))]
            if let Some(base) = sandbox {
                return stand_in(&base);
            }
            #[cfg(not(any(test, debug_assertions)))]
            let _ = sandbox;
            Err(PlanRefused::Seam(
                "a debug checker runs pacman's stand-in only".to_string(),
            ))
        }
        RealDecision::Panic => Err(PlanRefused::Seam(
            "a test asked for the checker's pacman".to_string(),
        )),
    }
}

/// What `fake-systemd-run` and scripts/check-release-no-sim.sh look for:
/// in a debug checker only.
#[cfg(any(test, debug_assertions))]
const STAND_IN_WITNESS: &str = "aurcheck::plan::stand_in: debug-only stand-in compiled in";

/// `<base>/usr/bin/pacman`, if `base` is an absolute folder other than `/`
/// and the stand-in is a regular executable file of its own: not a link,
/// neither setuid nor setgid, and not the real program.
#[cfg(any(test, debug_assertions))]
fn stand_in(base: &std::path::Path) -> Result<PathBuf, PlanRefused> {
    // Kept in the binary whatever the optimizer proves.
    std::hint::black_box(STAND_IN_WITNESS);
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let refuse = |why: &str| Err(PlanRefused::Seam(format!("the stand-in for pacman {why}")));
    if !base.is_absolute() || base == std::path::Path::new("/") {
        return refuse("has no sandbox");
    }
    let path = base.join("usr/bin/pacman");
    let Ok(meta) = std::fs::symlink_metadata(&path) else {
        return refuse("is missing");
    };
    if meta.file_type().is_symlink() {
        return refuse("is a link");
    }
    if !meta.is_file() || meta.permissions().mode() & 0o111 == 0 {
        return refuse("is not an executable file");
    }
    if meta.permissions().mode() & 0o6000 != 0 {
        return refuse("is setuid or setgid");
    }
    if let Ok(real) = std::fs::metadata(crate::backend::pacman::argv::PACMAN) {
        if (real.dev(), real.ino()) == (meta.dev(), meta.ino()) {
            return refuse("is the real program");
        }
        if real.len() == meta.len() {
            return refuse("has the real program's size");
        }
    }
    Ok(path)
}

/// Becomes pacman: `program` with `argv`'s arguments, the environment
/// cleared but `LC_ALL=C` and `PATH=/usr/bin`, from `/`, and only 0, 1 and
/// 2 inherited ([`crate::cloexec`]: when that fails, nothing runs). Returns
/// only when the `exec` failed or was refused.
// The checker's one `exec`: it replaces this process with pacman and starts
// no other (the store's processes start in `src/process.rs`, which this
// program does not compile).
#[allow(clippy::disallowed_methods)]
pub fn exec(program: &std::path::Path, argv: &Argv) -> PlanRefused {
    use std::os::unix::process::CommandExt;
    if let Err(why) = crate::cloexec::above_2() {
        return PlanRefused::Exec(why.kind());
    }
    let args: Vec<OsString> = argv.args().to_vec();
    let error = std::process::Command::new(program)
        .args(args)
        .env_clear()
        .env("LC_ALL", "C")
        .env("PATH", "/usr/bin")
        .current_dir("/")
        .exec();
    PlanRefused::Exec(error.kind())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(files: &[&str]) -> Vec<u8> {
        serde_json::to_vec(&serde_json::json!({ "files": files })).unwrap()
    }

    /// The argv, byte for byte, from the parsed names only.
    #[test]
    fn the_plan_argv_is_frozen() {
        let argv = plan_argv(&input(&[
            "foo-1.0-1-x86_64.pkg.tar.zst",
            "bar-2-1-any.pkg.tar.zst",
        ]))
        .unwrap();
        let parts: Vec<&str> = argv
            .as_slice()
            .iter()
            .map(|p| p.to_str().unwrap())
            .collect();
        assert_eq!(
            parts,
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
                "/hyprnux/built/foo-1.0-1-x86_64.pkg.tar.zst",
                "/hyprnux/built/bar-2-1-any.pkg.tar.zst",
            ]
        );
    }

    #[test]
    fn a_bad_file_list_runs_nothing() {
        let file = "foo-1.0-1-x86_64.pkg.tar.zst";
        assert_eq!(plan_argv(&input(&[])), Err(PlanRefused::Files));
        assert_eq!(plan_argv(&input(&[file, file])), Err(PlanRefused::Files));
        for bad in [
            input(&["../x.pkg.tar.zst"]),
            input(&["-x.pkg.tar.zst"]),
            input(&["foo"]),
            input(&[file; 9]),
            br#"{"files":[],"x":1}"#.to_vec(),
            b"not json".to_vec(),
            vec![b' '; PLAN_INPUT_MAX_BYTES + 1],
        ] {
            assert_eq!(plan_argv(&bad), Err(PlanRefused::Input), "{bad:?}");
        }
    }

    /// A test build never gets a program, whatever it is given; a debug
    /// stand-in that cannot apply refuses.
    #[test]
    fn the_seam_refuses_in_tests_and_never_falls_back() {
        assert!(matches!(program(None), Err(PlanRefused::Seam(_))));
        assert!(matches!(
            program(Some(PathBuf::from("/"))),
            Err(PlanRefused::Seam(_))
        ));
        assert!(stand_in(std::path::Path::new("/")).is_err());
        assert!(stand_in(std::path::Path::new("relative")).is_err());
        let scratch = crate::test_support::Scratch::new("aurcheck-stand-in");
        let base = scratch.path();
        assert!(stand_in(base).is_err(), "missing");
        std::fs::create_dir_all(base.join("usr/bin")).unwrap();
        std::os::unix::fs::symlink("/bin/true", base.join("usr/bin/pacman")).unwrap();
        assert!(stand_in(base).is_err(), "a link");
        std::fs::remove_file(base.join("usr/bin/pacman")).unwrap();
        std::fs::write(base.join("usr/bin/pacman"), b"#!/bin/sh\n").unwrap();
        assert!(stand_in(base).is_err(), "not executable");
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(
            base.join("usr/bin/pacman"),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        assert_eq!(stand_in(base).unwrap(), base.join("usr/bin/pacman"));
    }
}
