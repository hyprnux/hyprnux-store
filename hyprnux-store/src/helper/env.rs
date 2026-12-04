//! What the helper takes from its process (`docs/privileged-helper.md`
//! section 5.1), in this order:
//!
//! 1. Its arguments: none. Any `argv` but the program's own name exits 2
//!    before anything else is looked at.
//! 2. Debug builds only: a sandbox or test variable seen as uid 0 exits 9.
//!    A release build has neither the names nor the check, and reads no
//!    variable but the next one.
//! 3. `PKEXEC_UID`, parsed strictly. It names who asked, in the log and the
//!    result, and nothing else: no home folder, XDG folder or file of that
//!    user is ever looked up from it.
//!
//! The commit runner ([`check_runner`]) takes exactly one argument, the
//! transaction's id, and no variable: the same test variable check, then,
//! in a release build, root alone.

use std::ffi::{OsStr, OsString};

use super::exit::Exit;
use super::run_dir::is_run_name;
#[cfg(doc)]
use super::run_dir::RESERVED_ID;
use crate::ident::TransactionId;

/// The one variable the helper reads in a release build.
pub const UID_VARIABLE: &str = "PKEXEC_UID";

/// The sandbox and test variables. Debug builds only: a release build does
/// not contain these names (scripts/check-release-no-sim.sh).
#[cfg(debug_assertions)]
const TEST_VARIABLES: [&str; 2] = ["HYPRNUX_STORE_ROOT", "HYPRNUX_STORE_ELEVATE_CMD"];
#[cfg(debug_assertions)]
const TEST_VARIABLE_PREFIX: &str = "FAKE_";

/// Where the variables come from: the process, or a test's own list.
pub trait EnvSource {
    fn var(&self, name: &str) -> Option<OsString>;
    /// Every variable's name. Debug builds only, for the test variables.
    #[cfg(debug_assertions)]
    fn names(&self) -> Vec<OsString>;
}

/// The process's own environment.
// The entry points' alone: the tests use their own.
#[cfg_attr(test, allow(dead_code))]
pub struct ProcessEnv;

impl EnvSource for ProcessEnv {
    fn var(&self, name: &str) -> Option<OsString> {
        std::env::var_os(name)
    }

    #[cfg(debug_assertions)]
    fn names(&self) -> Vec<OsString> {
        std::env::vars_os().map(|(name, _)| name).collect()
    }
}

/// Who asked, by uid: for attribution in the log and the result only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Caller {
    uid: u32,
}

impl Caller {
    pub fn uid(self) -> u32 {
        self.uid
    }
}

/// Why the helper stops before it says anything on stdout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum StartError {
    #[error("takes no argument")]
    Arguments,
    #[cfg(debug_assertions)]
    #[error("a sandbox or test variable is set and this runs as root")]
    TestVariableAsRoot,
    #[error("PKEXEC_UID is missing")]
    NoCaller,
    #[error("PKEXEC_UID is not a uid")]
    BadCaller,
    /// The runner's one argument is not a transaction's id.
    #[error("takes one transaction id")]
    BadId,
    /// A release runner not started as root.
    #[cfg(not(debug_assertions))]
    #[error("runs as root only")]
    NotRoot,
}

impl StartError {
    pub fn exit(self) -> Exit {
        match self {
            Self::Arguments | Self::NoCaller | Self::BadCaller | Self::BadId => Exit::Request,
            #[cfg(debug_assertions)]
            Self::TestVariableAsRoot => Exit::TestVariableAsRoot,
            #[cfg(not(debug_assertions))]
            Self::NotRoot => Exit::Internal,
        }
    }
}

/// The checks before the protocol starts. `args` counts the whole `argv`,
/// the program's own name included; `euid` is the effective uid.
pub fn check(args: usize, euid: u32, env: &dyn EnvSource) -> Result<Caller, StartError> {
    if args != 1 {
        return Err(StartError::Arguments);
    }
    #[cfg(debug_assertions)]
    if euid == 0 && env.names().iter().any(|name| is_test_variable(name)) {
        return Err(StartError::TestVariableAsRoot);
    }
    #[cfg(not(debug_assertions))]
    let _ = euid;
    let raw = env.var(UID_VARIABLE).ok_or(StartError::NoCaller)?;
    let uid = parse_uid(&raw).ok_or(StartError::BadCaller)?;
    Ok(Caller { uid })
}

/// The commit runner's checks: `argv` is the program and one transaction
/// id (32 lowercase hex digits, not [`RESERVED_ID`]), and no test
/// variable is set as uid 0. A release runner runs as root only. No
/// variable is read.
pub fn check_runner(
    argv: &[OsString],
    euid: u32,
    env: &dyn EnvSource,
) -> Result<TransactionId, StartError> {
    let [_, id] = argv else {
        return Err(StartError::Arguments);
    };
    #[cfg(debug_assertions)]
    if euid == 0 && env.names().iter().any(|name| is_test_variable(name)) {
        return Err(StartError::TestVariableAsRoot);
    }
    #[cfg(not(debug_assertions))]
    {
        let _ = env;
        if euid != 0 {
            return Err(StartError::NotRoot);
        }
    }
    use std::os::unix::ffi::OsStrExt;
    if !is_run_name(id.as_bytes()) {
        return Err(StartError::BadId);
    }
    id.to_str()
        .and_then(|id| id.parse().ok())
        .ok_or(StartError::BadId)
}

/// Debug builds only: the sandbox standing in for `/`
/// (`HYPRNUX_STORE_ROOT`, set by `tests/fixtures/fake-pkexec`). Read after
/// [`check`], which already refused it as uid 0.
#[cfg(debug_assertions)]
#[cfg_attr(test, allow(dead_code))]
pub fn sandbox_root(env: &dyn EnvSource) -> Option<std::path::PathBuf> {
    env.var(TEST_VARIABLES[0]).map(std::path::PathBuf::from)
}

#[cfg(debug_assertions)]
fn is_test_variable(name: &OsStr) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let name = name.as_bytes();
    TEST_VARIABLES.iter().any(|known| name == known.as_bytes())
        || name.starts_with(TEST_VARIABLE_PREFIX.as_bytes())
}

/// A uid in its canonical decimal form: ASCII digits, no sign, no space,
/// no leading zero (but `0` itself), within `u32` and not `u32::MAX`
/// (`(uid_t) -1`, which names nobody).
fn parse_uid(raw: &OsStr) -> Option<u32> {
    let text = raw.to_str()?;
    let canonical = !text.is_empty()
        && text.bytes().all(|byte| byte.is_ascii_digit())
        && (text == "0" || !text.starts_with('0'));
    if !canonical {
        return None;
    }
    text.parse::<u32>().ok().filter(|&uid| uid != u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    /// A test's environment, recording each variable read by name.
    struct FakeEnv {
        vars: Vec<(OsString, OsString)>,
        read: RefCell<Vec<String>>,
    }

    impl FakeEnv {
        fn new(vars: &[(&str, &str)]) -> Self {
            Self {
                vars: vars
                    .iter()
                    .map(|(name, value)| (OsString::from(name), OsString::from(value)))
                    .collect(),
                read: RefCell::new(Vec::new()),
            }
        }

        fn read(&self) -> Vec<String> {
            self.read.borrow().clone()
        }
    }

    impl EnvSource for FakeEnv {
        fn var(&self, name: &str) -> Option<OsString> {
            self.read.borrow_mut().push(name.to_string());
            self.vars
                .iter()
                .find(|(known, _)| known == name)
                .map(|(_, value)| value.clone())
        }

        #[cfg(debug_assertions)]
        fn names(&self) -> Vec<OsString> {
            self.vars.iter().map(|(name, _)| name.clone()).collect()
        }
    }

    /// Everything a person's session holds that root must never follow.
    const SESSION: &[(&str, &str)] = &[
        ("PKEXEC_UID", "1000"),
        ("HOME", "/home/someone"),
        ("XDG_CONFIG_HOME", "/home/someone/.config"),
        ("XDG_RUNTIME_DIR", "/run/user/1000"),
        ("USER", "someone"),
        ("LD_PRELOAD", "/home/someone/evil.so"),
        ("PATH", "/home/someone/bin"),
    ];

    #[test]
    fn the_caller_comes_from_pkexec_uid_and_nothing_else_is_read() {
        let env = FakeEnv::new(SESSION);
        assert_eq!(check(1, 0, &env).map(Caller::uid), Ok(1000));
        assert_eq!(env.read(), ["PKEXEC_UID"]);
    }

    /// An argv of any length but one stops before the environment is
    /// looked at, test variables and missing caller included.
    #[test]
    fn any_argument_exits_2_before_anything_else() {
        for args in [0, 2, 3, 64] {
            let env = FakeEnv::new(&[("HYPRNUX_STORE_ROOT", "/srv"), ("FAKE_PACMAN", "1")]);
            let refused = check(args, 0, &env).unwrap_err();
            assert_eq!(refused, StartError::Arguments, "{args}");
            assert_eq!(refused.exit().code(), 2);
            assert!(env.read().is_empty(), "{args}");
        }
    }

    #[test]
    fn a_missing_or_malformed_uid_exits_2() {
        let env = FakeEnv::new(&[]);
        assert_eq!(check(1, 0, &env), Err(StartError::NoCaller));
        assert_eq!(StartError::NoCaller.exit().code(), 2);
        for bad in [
            "",
            " 1000",
            "1000 ",
            "1000\n",
            "+1000",
            "-1",
            "01000",
            "00",
            "1e3",
            "0x3e8",
            "1_000",
            "١٠٠٠",
            "4294967295",
            "4294967296",
            "99999999999999999999",
            "1000;0",
        ] {
            let env = FakeEnv::new(&[("PKEXEC_UID", bad)]);
            assert_eq!(check(1, 0, &env), Err(StartError::BadCaller), "{bad:?}");
        }
        assert_eq!(StartError::BadCaller.exit().code(), 2);
    }

    #[test]
    fn a_uid_that_is_not_unicode_is_refused() {
        use std::os::unix::ffi::OsStringExt;
        assert_eq!(parse_uid(&OsString::from_vec(vec![b'1', 0xff])), None);
    }

    #[test]
    fn canonical_uids_parse() {
        for (text, uid) in [
            ("0", 0),
            ("1", 1),
            ("1000", 1000),
            ("65534", 65534),
            ("4294967294", u32::MAX - 1),
        ] {
            assert_eq!(parse_uid(OsStr::new(text)), Some(uid), "{text}");
        }
    }

    #[cfg(debug_assertions)]
    #[test]
    fn a_test_variable_as_root_exits_9_before_anything_else() {
        for name in [
            "HYPRNUX_STORE_ROOT",
            "HYPRNUX_STORE_ELEVATE_CMD",
            "FAKE_",
            "FAKE_PACMAN",
            "FAKE_PKEXEC_UID",
        ] {
            // No PKEXEC_UID at all: the check comes first.
            let env = FakeEnv::new(&[(name, "x")]);
            let refused = check(1, 0, &env).unwrap_err();
            assert_eq!(refused, StartError::TestVariableAsRoot, "{name}");
            assert_eq!(refused.exit().code(), 9);
            assert!(env.read().is_empty(), "{name}");
        }
    }

    /// Not root: the sandbox runs this way in a debug build.
    #[cfg(debug_assertions)]
    #[test]
    fn a_test_variable_is_allowed_when_not_root() {
        let env = FakeEnv::new(&[("PKEXEC_UID", "1000"), ("HYPRNUX_STORE_ROOT", "/srv")]);
        assert_eq!(check(1, 1000, &env).map(Caller::uid), Ok(1000));
    }

    /// Names close to the test variables are not them.
    #[cfg(debug_assertions)]
    #[test]
    fn only_the_test_variables_count() {
        let env = FakeEnv::new(&[
            ("PKEXEC_UID", "1000"),
            ("HYPRNUX_STORE", "x"),
            ("HYPRNUX_STORE_ROOTS", "x"),
            ("fake_pacman", "x"),
            ("NOT_FAKE_X", "x"),
        ]);
        assert_eq!(check(1, 0, &env).map(Caller::uid), Ok(1000));
    }

    /// A release build reads no test variable: as uid 0 with all of them
    /// set, it reads `PKEXEC_UID` alone and goes on.
    #[cfg(not(debug_assertions))]
    #[test]
    fn a_release_build_does_not_know_the_test_variables() {
        let env = FakeEnv::new(&[
            ("PKEXEC_UID", "1000"),
            ("HYPRNUX_STORE_ROOT", "/srv"),
            ("HYPRNUX_STORE_ELEVATE_CMD", "/srv/fake-pkexec"),
            ("FAKE_PACMAN", "1"),
        ]);
        assert_eq!(check(1, 0, &env).map(Caller::uid), Ok(1000));
        assert_eq!(env.read(), ["PKEXEC_UID"]);
    }

    fn argv(parts: &[&str]) -> Vec<OsString> {
        parts.iter().map(OsString::from).collect()
    }

    const ID: &str = "0123456789abcdef0123456789abcdef";

    /// The runner takes its program and one id, nothing more or less, and
    /// reads no variable.
    #[test]
    fn the_runner_takes_one_transaction_id() {
        let euid = if cfg!(debug_assertions) { 1000 } else { 0 };
        let env = FakeEnv::new(SESSION);
        assert_eq!(
            check_runner(&argv(&["commit", ID]), euid, &env).map(|id| id.to_string()),
            Ok(ID.to_string())
        );
        assert!(env.read().is_empty());
        for bad in [&["commit"][..], &["commit", ID, ID], &["commit", "--", ID]] {
            assert_eq!(
                check_runner(&argv(bad), euid, &env),
                Err(StartError::Arguments),
                "{bad:?}"
            );
        }
        let upper = ID.to_uppercase();
        for bad in [
            "0123456789abcdef0123456789abcde",
            "0123456789abcdef0123456789abcdef0",
            upper.as_str(),
            "../23456789abcdef0123456789abcdef",
            "00112233445566778899aabbccddeeff",
            "",
        ] {
            let got = check_runner(&argv(&["commit", bad]), euid, &env);
            assert_eq!(got, Err(StartError::BadId), "{bad}");
            assert_eq!(StartError::BadId.exit(), Exit::Request);
        }
    }

    /// Debug builds: a test variable as uid 0 stops the runner (exit 9).
    #[cfg(debug_assertions)]
    #[test]
    fn a_runner_with_a_test_variable_as_root_exits_9() {
        let env = FakeEnv::new(&[("FAKE_COMMIT_WATCHDOG_MS", "10")]);
        let got = check_runner(&argv(&["commit", ID]), 0, &env);
        assert_eq!(got, Err(StartError::TestVariableAsRoot));
        assert!(check_runner(&argv(&["commit", ID]), 1000, &env).is_ok());
    }

    /// Release builds: the runner runs as root only.
    #[cfg(not(debug_assertions))]
    #[test]
    fn a_release_runner_runs_as_root_only() {
        let env = FakeEnv::new(&[]);
        let got = check_runner(&argv(&["commit", ID]), 1000, &env);
        assert_eq!(got, Err(StartError::NotRoot));
        assert!(check_runner(&argv(&["commit", ID]), 0, &env).is_ok());
    }
}
