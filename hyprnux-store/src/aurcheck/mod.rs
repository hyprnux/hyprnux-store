//! The checker, `hyprnux-store-aurbuild-check` (`docs/privileged-helper.md`
//! section 9.7): what root never parses itself, parsed unprivileged. Root
//! starts it through `systemd-run --pipe` as `hyprnux-aurbuild`, in a unit
//! with no network, no capability and no writable file system
//! ([`crate::helper::aur::checker::CheckerUnit`]), and reads its answer as
//! closed JSON ([`answer`]), every value checked again.
//!
//! One argument, the mode, one fixed word:
//!
//! - `package`: a built package on stdin ([`package`]); prints a
//!   [`answer::PackageAnswer`];
//! - `plan`: the install's file names on stdin; becomes pacman's `-Up`
//!   print ([`plan`]);
//! - `srcinfo`: a recipe's `.SRCINFO` on stdin (section 9.4, [`srcinfo`]);
//!   prints a [`answer::SrcinfoAnswer`].
//!
//! Before it reads anything, it tries a socket of each family of
//! [`FAMILIES`] and stops unless each was refused with `EAFNOSUPPORT`
//! ([`sandbox_in_place`]): its unit's `RestrictAddressFamilies=` must have
//! refused them all.
//! It refuses to run as root or with a group not its own
//! ([`own_groups_only`]), and any refusal is a non-zero exit with its
//! reason on stderr and nothing on stdout: root refuses the install or the
//! build (`build_check`, `checker`, or `checker_sandbox`), and never reads
//! stderr as an answer.

pub mod answer;
pub mod package;
pub mod plan;
pub mod srcinfo;

use std::io::{Read, Write};

/// What the checker exits with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckExit {
    /// The answer is on stdout.
    Done = 0,
    /// Not one argument, or not a mode.
    Usage = 2,
    /// The input is not what the mode reads.
    Refused = 3,
    /// Run as root, or the seam refused.
    Environment = 4,
    /// Writing the answer failed.
    Output = 5,
    /// A supplementary group other than its own ([`own_groups_only`]).
    Groups = 6,
    /// A socket opened, or failed for another reason than its family
    /// being refused: the unit's sandbox is not proven in place
    /// ([`sandbox_in_place`]).
    Sandbox = answer::SANDBOX_EXIT as isize,
}

/// The address families the checker tries before it reads anything: the
/// local, network and kernel sockets an exploit of a parser would reach
/// for. Each must be refused.
pub const FAMILIES: [rustix::net::AddressFamily; 4] = [
    rustix::net::AddressFamily::UNIX,
    rustix::net::AddressFamily::INET,
    rustix::net::AddressFamily::INET6,
    rustix::net::AddressFamily::NETLINK,
];

/// Whether `tries` was refused a socket of every family of [`FAMILIES`]
/// with `EAFNOSUPPORT`, what `RestrictAddressFamilies=` answers: `tries`
/// makes one (closing it at once) and returns how that went. A socket that
/// opens, or any other error (`EMFILE`, `ENOMEM`, `EPERM`…), proves no
/// sandbox, and the first stops the check.
pub fn sandbox_in_place(
    tries: &mut dyn FnMut(rustix::net::AddressFamily) -> rustix::io::Result<()>,
) -> bool {
    FAMILIES
        .into_iter()
        .all(|family| tries(family) == Err(rustix::io::Errno::AFNOSUPPORT))
}

/// The most supplementary groups the program reads (`NGROUPS_MAX` is far
/// more): with more, `getgroups` fails, and that refuses too.
pub const GROUPS_MAX: usize = 64;

/// Whether `getgroups` said the checker has no group but `gid`, its own:
/// `listed` is what the call returned (-1 when it failed), `groups` the
/// buffer it filled. systemd's `User=` adds the account's groups through
/// NSS (`/etc/group`, but also systemd-userdb, LDAP or sssd), which root's
/// check of `/etc/group` cannot see; a group such as `docker` would hand
/// root to whoever parses the untrusted input.
pub fn own_groups_only(listed: i32, groups: &[u32], gid: u32) -> bool {
    let Ok(listed) = usize::try_from(listed) else {
        return false;
    };
    groups
        .get(..listed)
        .is_some_and(|listed| listed.iter().all(|&group| group == gid))
}

/// The mode, the checker's one argument.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Srcinfo,
    Package,
    Plan,
}

impl Mode {
    pub const ALL: [Mode; 3] = [Self::Srcinfo, Self::Package, Self::Plan];

    pub const fn word(self) -> &'static str {
        match self {
            Self::Srcinfo => "srcinfo",
            Self::Package => "package",
            Self::Plan => "plan",
        }
    }

    pub fn from_word(word: &[u8]) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|mode| mode.word().as_bytes() == word)
    }
}

/// The program's `main`, minus reading its arguments and environment:
/// `args` without the program, `euid`, the sandbox a debug build may name,
/// and `sockets`, what tries a socket ([`sandbox_in_place`]), first of all.
pub fn run<R: Read, W: Write>(
    args: &[std::ffi::OsString],
    euid: u32,
    sandbox: Option<std::path::PathBuf>,
    sockets: &mut dyn FnMut(rustix::net::AddressFamily) -> rustix::io::Result<()>,
    stdin: R,
    stdout: &mut W,
) -> CheckExit {
    use std::os::unix::ffi::OsStrExt;
    if !sandbox_in_place(sockets) {
        eprintln!("hyprnux-store-aurbuild-check: a socket was not refused: no sandbox");
        return CheckExit::Sandbox;
    }
    let [mode] = args else {
        eprintln!("hyprnux-store-aurbuild-check: one argument, the mode");
        return CheckExit::Usage;
    };
    let Some(mode) = Mode::from_word(mode.as_bytes()) else {
        eprintln!("hyprnux-store-aurbuild-check: not a mode");
        return CheckExit::Usage;
    };
    if euid == 0 {
        eprintln!("hyprnux-store-aurbuild-check: refuses to run as root");
        return CheckExit::Environment;
    }
    match mode {
        Mode::Srcinfo => match srcinfo::check_srcinfo(stdin) {
            Ok(answer) => write_answer(&answer, stdout),
            Err(why) => {
                eprintln!("hyprnux-store-aurbuild-check: {why}");
                CheckExit::Refused
            }
        },
        Mode::Package => match package::check_package(stdin, package::Limits::default()) {
            Ok(answer) => write_answer(&answer, stdout),
            Err(why) => {
                eprintln!("hyprnux-store-aurbuild-check: {why}");
                CheckExit::Refused
            }
        },
        Mode::Plan => {
            let mut input = Vec::new();
            if stdin
                .take(answer::PLAN_INPUT_MAX_BYTES as u64 + 1)
                .read_to_end(&mut input)
                .is_err()
            {
                eprintln!("hyprnux-store-aurbuild-check: reading stdin");
                return CheckExit::Refused;
            }
            let argv = match plan::plan_argv(&input) {
                Ok(argv) => argv,
                Err(why) => {
                    eprintln!("hyprnux-store-aurbuild-check: {why}");
                    return CheckExit::Refused;
                }
            };
            let program = match plan::program(sandbox) {
                Ok(program) => program,
                Err(why) => {
                    eprintln!("hyprnux-store-aurbuild-check: {why}");
                    return CheckExit::Environment;
                }
            };
            let why = plan::exec(&program, &argv);
            eprintln!("hyprnux-store-aurbuild-check: {why}");
            CheckExit::Environment
        }
    }
}

/// Prints `answer` as one JSON line of at most
/// [`answer::ANSWER_MAX_BYTES`]; a longer one is refused, unprinted.
fn write_answer<A: serde::Serialize, W: Write>(answer: &A, stdout: &mut W) -> CheckExit {
    let mut line = serde_json::to_vec(answer).expect("an answer serializes");
    line.push(b'\n');
    if line.len() > answer::ANSWER_MAX_BYTES {
        eprintln!("hyprnux-store-aurbuild-check: the answer is too long");
        return CheckExit::Refused;
    }
    match stdout.write_all(&line).and_then(|()| stdout.flush()) {
        Ok(()) => CheckExit::Done,
        Err(_) => CheckExit::Output,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn os(args: &[&str]) -> Vec<std::ffi::OsString> {
        args.iter().map(std::ffi::OsString::from).collect()
    }

    /// A sandbox's `socket`: every family refused.
    fn refused(_: rustix::net::AddressFamily) -> rustix::io::Result<()> {
        Err(rustix::io::Errno::AFNOSUPPORT)
    }

    /// Any one family that opens stops the checker before it reads its
    /// mode or its input, with nothing on stdout; every family is tried
    /// until one opens.
    #[test]
    fn a_socket_that_opens_stops_it_before_any_input() {
        struct Unread;
        impl Read for Unread {
            fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
                panic!("the input was read");
            }
        }
        let mut tried = Vec::new();
        assert!(sandbox_in_place(&mut |family| {
            tried.push(family);
            refused(family)
        }));
        assert_eq!(tried, FAMILIES);
        for open in FAMILIES {
            for mode in ["srcinfo", "package", "plan", "--help"] {
                let mut out = Vec::new();
                let mut sockets = |family| {
                    if family == open {
                        Ok(())
                    } else {
                        refused(family)
                    }
                };
                assert_eq!(
                    run(&os(&[mode]), 1000, None, &mut sockets, Unread, &mut out),
                    CheckExit::Sandbox,
                    "{open:?} {mode}"
                );
                assert!(out.is_empty());
            }
        }
        assert_eq!(CheckExit::Sandbox as i32, answer::SANDBOX_EXIT);
        // Its own code: no other exit has it.
        for other in [
            CheckExit::Done,
            CheckExit::Usage,
            CheckExit::Refused,
            CheckExit::Environment,
            CheckExit::Output,
            CheckExit::Groups,
        ] {
            assert_ne!(other as i32, answer::SANDBOX_EXIT);
        }
    }

    /// A family refused for any reason but `EAFNOSUPPORT` proves no
    /// sandbox: out of descriptors or memory, or refused by something else,
    /// it may well open in the next run. Each stops the checker as a socket
    /// that opens does.
    #[test]
    fn a_socket_error_other_than_a_refused_family_stops_it_too() {
        use rustix::io::Errno;
        for errno in [
            Errno::MFILE,
            Errno::NFILE,
            Errno::NOMEM,
            Errno::NOBUFS,
            Errno::PERM,
            Errno::ACCESS,
            Errno::INVAL,
            Errno::PROTONOSUPPORT,
        ] {
            for failing in FAMILIES {
                let mut sockets = |family| {
                    if family == failing {
                        Err(errno)
                    } else {
                        refused(family)
                    }
                };
                let mut out = Vec::new();
                assert_eq!(
                    run(
                        &os(&["srcinfo"]),
                        1000,
                        None,
                        &mut sockets,
                        &b""[..],
                        &mut out
                    ),
                    CheckExit::Sandbox,
                    "{errno:?} on {failing:?}"
                );
                assert!(out.is_empty());
            }
        }
    }

    #[test]
    fn the_mode_is_one_fixed_word() {
        for args in [
            &[][..],
            &["package", "plan"],
            &["Package"],
            &["package "],
            &["--help"],
        ] {
            let mut out = Vec::new();
            assert_eq!(
                run(&os(args), 1000, None, &mut refused, &b""[..], &mut out),
                CheckExit::Usage,
                "{args:?}"
            );
            assert!(out.is_empty());
        }
        for mode in Mode::ALL {
            assert_eq!(Mode::from_word(mode.word().as_bytes()), Some(mode));
        }
    }

    #[test]
    fn a_group_but_its_own_refuses() {
        let gid = 961;
        assert!(own_groups_only(0, &[], gid));
        assert!(own_groups_only(0, &[0; GROUPS_MAX], gid));
        assert!(own_groups_only(1, &[gid], gid));
        assert!(own_groups_only(2, &[gid, gid, 0], gid));
        // `docker`, or a group the user namespace does not map (65534).
        assert!(!own_groups_only(1, &[970], gid));
        assert!(!own_groups_only(2, &[gid, 65_534], gid));
        assert!(!own_groups_only(1, &[0], gid));
        // The call failed, or said more than its buffer holds.
        assert!(!own_groups_only(-1, &[gid], gid));
        assert!(!own_groups_only(i32::MIN, &[], gid));
        assert!(!own_groups_only(2, &[gid], gid));
        // Its own exit, which root logs with its `build_check`, `checker`.
        assert_eq!(CheckExit::Groups as i32, 6);
    }

    #[test]
    fn it_refuses_root_and_prints_nothing() {
        for (args, euid, want) in [
            (&["package"][..], 0, CheckExit::Environment),
            (&["plan"], 0, CheckExit::Environment),
            (&["srcinfo"], 0, CheckExit::Environment),
        ] {
            let mut out = Vec::new();
            assert_eq!(
                run(&os(args), euid, None, &mut refused, &b""[..], &mut out),
                want
            );
            assert!(out.is_empty());
        }
    }

    /// srcinfo mode prints one answer line its reader takes back, and a
    /// recipe it does not read is refused with nothing on stdout.
    #[test]
    fn srcinfo_mode_prints_the_answer_or_nothing() {
        let input =
            b"pkgbase = foo\n\tpkgver = 1\n\tpkgrel = 1\n\tarch = x86_64\n\npkgname = foo\n";
        let mut out = Vec::new();
        assert_eq!(
            run(
                &os(&["srcinfo"]),
                1000,
                None,
                &mut refused,
                &input[..],
                &mut out
            ),
            CheckExit::Done
        );
        assert!(out.ends_with(b"\n"));
        let answer = answer::read_srcinfo_answer(&out).expect("the line reads back");
        assert_eq!(answer.pkgbase.as_str(), "foo");
        for bad in [&b""[..], b"pkgbase = foo\n\tunknown = 1\n", b"\xff"] {
            let mut out = Vec::new();
            assert_eq!(
                run(&os(&["srcinfo"]), 1000, None, &mut refused, bad, &mut out),
                CheckExit::Refused
            );
            assert!(out.is_empty());
        }
    }

    /// A test build never execs: plan mode stops at the seam.
    #[test]
    fn plan_mode_in_a_test_stops_at_the_seam() {
        let input = br#"{"files":["foo-1-1-any.pkg.tar.zst"]}"#;
        let mut out = Vec::new();
        assert_eq!(
            run(
                &os(&["plan"]),
                1000,
                None,
                &mut refused,
                &input[..],
                &mut out
            ),
            CheckExit::Environment
        );
        assert!(out.is_empty());
    }

    /// The keyring's reader is not reachable from the checker or the AUR
    /// modules (MUST f): its module is private to the keyring, and none of
    /// these files names it.
    #[test]
    fn no_aur_module_names_the_keyring_reader() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = Vec::new();
        for dir in ["aurcheck", "helper/aur"] {
            let mut stack = vec![root.join(dir)];
            while let Some(dir) = stack.pop() {
                for entry in std::fs::read_dir(&dir).unwrap() {
                    let path = entry.unwrap().path();
                    if path.is_dir() {
                        stack.push(path);
                    } else if path.extension().is_some_and(|e| e == "rs") {
                        files.push(path);
                    }
                }
            }
        }
        files.push(root.join("bin/hyprnux-store-aurbuild-check.rs"));
        assert!(files.len() > 5);
        for file in files {
            let text = std::fs::read_to_string(&file).unwrap();
            let code: String = text
                .lines()
                .filter(|line| !line.trim_start().starts_with("//"))
                .collect::<Vec<_>>()
                .join("\n");
            for needle in ["keyring::", "keyring/", "pkginfo::read", "mod keyring"] {
                // This test names them in its own strings.
                if file.ends_with("aurcheck/mod.rs") {
                    continue;
                }
                assert!(!code.contains(needle), "{} names {needle}", file.display());
            }
        }
    }
}
