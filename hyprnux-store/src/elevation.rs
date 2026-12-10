//! How the app asks for root to run one of the helper's entry points
//! (`docs/privileged-helper.md` sections 3 and 8): through the real
//! `pkexec`, through a test stand-in, or not at all.
//!
//! - [`Elevation::Pkexec`]: `/usr/bin/pkexec <entry point>`, by absolute
//!   path, with no other argument: the request goes on the helper's stdin.
//!   Before anything starts, the entry point and every folder above it are
//!   checked ([`check_entry_point`]); a failure refuses before any prompt.
//! - [`Elevation::Helper`]: debug and test builds only, a stand-in
//!   (`tests/fixtures/fake-pkexec`) given the same entry point and the
//!   sandbox standing in for `/`. Reached only through
//!   `HYPRNUX_STORE_ELEVATE_CMD` and `HYPRNUX_STORE_ROOT` together, or
//!   built by a test, and never a program that could elevate for real
//!   ([`check_stand_in`]).
//! - [`Elevation::Refuse`]: starts nothing.
//!
//! What [`Elevation::from_env`] gives ([`decide`], with the stand-in's
//! checks after it):
//!
//! | Build | No override | An override |
//! |---|---|---|
//! | test (debug or release) | `Refuse` | `Refuse` (nothing is read) |
//! | debug | `Pkexec`, as the package, whatever its features | `Helper` when both variables are absolute and the stand-in passes, else `Refuse` and a warning |
//! | release | `Pkexec` with the `pkexec` feature (`RELEASE_PKEXEC`; the PKGBUILD's, and `window-gate` implies it), else `Refuse` | `Refuse` and a warning |
//!
//! A debug build outside a test is the latest build a person runs from the
//! checkout (`cargo run`): it asks for the password and runs the
//! installed helper exactly as the package does, so it changes the real
//! system once the person confirms. An override never falls back to it.
//!
//! A release build does not contain the test variables' names
//! (scripts/check-release-no-sim.sh): it reads no variable of its own, so
//! any `HYPRNUX_STORE_*` it sees is an override it cannot honour.
//!
//! Nothing here starts a process: a [`Launch`] is the argv the execution
//! seam runs (`process::start_helper`, which checks it again).

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use hyprnux_policy::{owned_and_not_writable, Untrusted};
use rustix::fs::{FileType, Mode, OFlags, Stat};
use rustix::io::Errno;

use crate::helper::root::{DirRefused, HelperRoot};
use crate::helper::Family;

/// The real `pkexec`, by absolute path: no `PATH` lookup can redirect it.
pub const PKEXEC: &str = "/usr/bin/pkexec";

/// Where the helper's entry points are installed, root's alone.
pub const ENTRY_DIR: &str = "/usr/lib/hyprnux-store";

/// Whether a release build asks for a password at all: only a build with
/// the `pkexec` feature, which alone turns it on there (a debug build
/// outside a test always does, [`decide`]). It is never a default
/// feature; the PKGBUILD names it, and `window-gate` (the first real run's
/// FIFO bench, never the PKGBUILD's) implies it. Even on, nothing starts
/// while the root helper is not installed
/// ([`crate::runners::Runners::from_startup`]).
#[cfg(not(debug_assertions))]
pub(crate) const RELEASE_PKEXEC: bool = cfg!(feature = "pkexec");

/// What a release build says about [`RELEASE_PKEXEC`] in its own bytes,
/// kept there (`#[used]`) whatever starts the helper:
/// scripts/check-release-no-sim.sh requires the packaged binary to hold the
/// words of `true`, and refuses one holding those of `false`.
#[cfg(not(debug_assertions))]
#[used]
static RELEASE_PKEXEC_WORDS: &str = if RELEASE_PKEXEC {
    "hyprnux-store: release pkexec is on"
} else {
    "hyprnux-store: release pkexec is off"
};

/// Release builds: the prefix of every variable the app could be pointed
/// at a test seam with. The app reads none in a release build.
#[cfg(not(debug_assertions))]
const OVERRIDE_PREFIX: &str = "HYPRNUX_STORE_";

/// Release builds: whether `name` is a variable of [`OVERRIDE_PREFIX`].
#[cfg(not(debug_assertions))]
fn is_override(name: &std::ffi::OsStr) -> bool {
    use std::os::unix::ffi::OsStrExt;
    name.as_bytes().starts_with(OVERRIDE_PREFIX.as_bytes())
}

/// The stand-in's program (debug builds only).
#[cfg(debug_assertions)]
const COMMAND_VARIABLE: &str = "HYPRNUX_STORE_ELEVATE_CMD";

/// The sandbox standing in for `/`: read from the app's environment in a
/// debug build, and handed to the stand-in under the same name.
#[cfg(any(test, debug_assertions))]
const SANDBOX_VARIABLE: &str = "HYPRNUX_STORE_ROOT";

/// The programs a stand-in must never be, by name or once resolved.
#[cfg(any(test, debug_assertions))]
const ELEVATION_TOOLS: [&str; 4] = ["pkexec", "sudo", "doas", "run0"];

/// How a run of the helper asks for root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Elevation {
    /// The real `pkexec`, once the installed entry point passes
    /// [`check_entry_point`].
    Pkexec,
    /// A stand-in run with `pkexec`'s argv tail, given `sandbox` as
    /// `HYPRNUX_STORE_ROOT`. It never elevates and never prompts. Debug and
    /// test builds only.
    #[cfg(any(test, debug_assertions))]
    Helper { program: PathBuf, sandbox: PathBuf },
    /// Starts nothing: the default of a test, and what a session gets when
    /// a test override cannot be honoured. A test seam never falls back to
    /// the real prompt.
    Refuse,
}

/// Why no helper was started. Nothing was, whichever it is, and no prompt
/// was shown.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ElevationError {
    /// [`Elevation::Refuse`].
    #[error("this run starts nothing as root")]
    Refused,
    /// A folder from `/` to [`ENTRY_DIR`] cannot be trusted.
    #[error(transparent)]
    Folder(DirRefused),
    #[error("{0}: no such file")]
    Missing(PathBuf),
    #[error("{0}: a symbolic link")]
    Symlink(PathBuf),
    #[error("{0}: not a regular file")]
    NotARegularFile(PathBuf),
    #[error("{0}: {1}")]
    Untrusted(PathBuf, Untrusted),
    #[error("{0}: error {1}")]
    Io(PathBuf, i32),
    /// The stand-in cannot be used (debug and test builds).
    #[cfg(any(test, debug_assertions))]
    #[error("the test stand-in {0}: {1}")]
    StandIn(PathBuf, StandInRefused),
}

impl ElevationError {
    /// Whether the root helper is simply not installed: its entry point,
    /// or a folder on the way to it, does not exist. Every other refusal of
    /// the installed files is an installation that cannot be trusted.
    pub fn is_not_installed(&self) -> bool {
        matches!(
            self,
            Self::Missing(_) | Self::Folder(DirRefused::Missing(_))
        )
    }
}

/// The entry points the app starts: an install's, a removal's and the
/// system update's, the families
/// [`crate::planner::pacman_runner::PacmanRunner`] launches.
const APP_FAMILIES: [Family; 3] = [Family::Install, Family::Remove, Family::Update];

/// Whether the root helper the app starts is installed: `false` when any
/// of its [`APP_FAMILIES`] entry points [`ElevationError::is_not_installed`]
/// (one package ships them together). One that is there but fails its
/// check counts as installed: its launch refuses, as `unsafe_install`.
/// Nothing is started.
pub fn helper_installed() -> bool {
    helper_installed_in(&HelperRoot::system())
}

/// Test builds: [`Elevation::Pkexec`]'s launch of `family` through
/// [`Elevation::launch`]'s own code, its entry point looked up under `root`
/// (a sandbox standing in for `/`) instead of the system's.
#[cfg(test)]
pub fn pkexec_launch_under(root: &HelperRoot, family: Family) -> Result<Launch, ElevationError> {
    Elevation::Pkexec.launch_in(root, family)
}

/// [`helper_installed`] under `root`: always the system's, but in a test.
fn helper_installed_in(root: &HelperRoot) -> bool {
    families_installed_in(root, &APP_FAMILIES)
}

/// The entry points of the old AUR build flow: `build`, which the
/// optional `hyprnux-store-aurbuild` package ships (the app never installs
/// it), then `install-aur`, the root helper's.
const AUR_BUILD_FAMILIES: [Family; 2] = Family::AUR;

/// Whether the old AUR build flow may start: `false` when any of the
/// [`AUR_BUILD_FAMILIES`] entry points [`ElevationError::is_not_installed`].
/// It says nothing of the root helper itself ([`helper_installed`]): its
/// absence means "AUR building is not installed", never "no helper".
/// Without it that flow's runner starts nothing
/// ([`Elevation::aur_build_missing`]). Nothing is started.
pub fn aur_build_installed() -> bool {
    aur_build_installed_in(&HelperRoot::system())
}

/// [`aur_build_installed`] under `root`: always the system's, but in a
/// test or under a stand-in's sandbox.
fn aur_build_installed_in(root: &HelperRoot) -> bool {
    aur_build_missing_in(root).is_empty()
}

/// The [`AUR_BUILD_FAMILIES`] entry points under `root` that
/// [`ElevationError::is_not_installed`], by their installed paths, in that
/// order: empty when AUR building is installed (one that is there but fails
/// its check counts as installed). Nothing is started.
fn aur_build_missing_in(root: &HelperRoot) -> Vec<PathBuf> {
    missing_in(root, &AUR_BUILD_FAMILIES)
}

/// Whether the AUR install may start: `false` when the root helper's
/// `install-aur` entry point, which installs what the app built,
/// [`ElevationError::is_not_installed`]. `build` plays no part. Without it
/// the AUR offers no install ([`Elevation::install_aur_missing`]). Nothing
/// is started.
pub fn install_aur_installed() -> bool {
    install_aur_installed_in(&HelperRoot::system())
}

/// [`install_aur_installed`] under `root`: always the system's, but in a
/// test or under a stand-in's sandbox.
fn install_aur_installed_in(root: &HelperRoot) -> bool {
    install_aur_missing_in(root).is_empty()
}

/// The `install-aur` entry point's installed path when it
/// [`ElevationError::is_not_installed`] under `root`, else nothing (one
/// that is there but fails its check counts as installed). The one reading
/// behind [`install_aur_installed`] and `--check-sources`'s `aur` line.
/// Nothing is started.
pub(crate) fn install_aur_missing_in(root: &HelperRoot) -> Vec<PathBuf> {
    missing_in(root, &[Family::InstallAur])
}

/// The `families` entry points under `root` that
/// [`ElevationError::is_not_installed`], by their installed paths, in that
/// order.
fn missing_in(root: &HelperRoot, families: &[Family]) -> Vec<PathBuf> {
    families
        .iter()
        .copied()
        .filter(
            |&family| matches!(check_entry_point(root, family), Err(why) if why.is_not_installed()),
        )
        .map(entry_point)
        .collect()
}

/// Whether none of `families`' entry points under `root` is missing; one
/// that is there but fails its check counts as installed.
fn families_installed_in(root: &HelperRoot, families: &[Family]) -> bool {
    families.iter().all(
        |&family| !matches!(check_entry_point(root, family), Err(why) if why.is_not_installed()),
    )
}

/// Why a program cannot stand in for `pkexec`.
#[cfg(any(test, debug_assertions))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum StandInRefused {
    #[error("is not an absolute path")]
    Relative,
    #[error("cannot be resolved")]
    Unresolved,
    #[error("is not a regular file")]
    NotARegularFile,
    #[error("is a real elevation tool")]
    ElevationTool,
    #[error("is setuid or setgid")]
    SetId,
}

/// `fake-pkexec`'s own inputs a test may hand a stand-in through its
/// [`Launch`]: they are never read from the app's environment.
#[cfg(test)]
pub const FAKE_PKEXEC_INPUTS: [&str; 3] = [
    "FAKE_PKEXEC_MODE",
    "FAKE_PKEXEC_HELPERS",
    "FAKE_PKEXEC_UMASK",
];

/// How to start one entry point: the program and its one argument.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launch {
    argv: Vec<OsString>,
    #[cfg(any(test, debug_assertions))]
    sandbox: Option<PathBuf>,
    /// Test builds: [`FAKE_PKEXEC_INPUTS`] the stand-in gets.
    #[cfg(test)]
    fake_env: Vec<(&'static str, OsString)>,
}

impl Launch {
    /// `pkexec` (or the stand-in), then the entry point's installed path:
    /// nothing else, nothing from a request or the catalog.
    pub fn argv(&self) -> &[OsString] {
        &self.argv
    }

    /// The one variable a stand-in gets: the sandbox standing in for `/`.
    /// `None` for `pkexec`.
    #[cfg(any(test, debug_assertions))]
    pub fn stand_in_env(&self) -> Option<(&'static str, &Path)> {
        self.sandbox
            .as_deref()
            .map(|sandbox| (SANDBOX_VARIABLE, sandbox))
    }

    /// Test builds: the stand-in also gets `name` (one of
    /// [`FAKE_PKEXEC_INPUTS`]) set to `value`. A test mistake, another name
    /// or a launch of `pkexec`, panics.
    #[cfg(test)]
    pub fn with_fake(mut self, name: &'static str, value: impl Into<OsString>) -> Self {
        assert!(FAKE_PKEXEC_INPUTS.contains(&name), "{name}");
        assert!(self.sandbox.is_some(), "only a stand-in takes {name}");
        self.fake_env.push((name, value.into()));
        self
    }

    /// Test builds: what [`Self::with_fake`] set.
    #[cfg(test)]
    pub fn fake_env(&self) -> &[(&'static str, OsString)] {
        &self.fake_env
    }

    /// Test builds: this launch of the real pkexec, run by the stand-in
    /// `program` with `sandbox` in pkexec's place. The entry point stays the
    /// one [`Elevation::Pkexec`] checked. A launch that is not the real
    /// pkexec's, or a stand-in that fails [`check_stand_in`], refuses.
    #[cfg(test)]
    pub fn through_stand_in(
        mut self,
        program: PathBuf,
        sandbox: PathBuf,
    ) -> Result<Self, ElevationError> {
        let pkexec = self
            .argv
            .first()
            .is_some_and(|first| Path::new(first) == Path::new(PKEXEC));
        if !pkexec || self.sandbox.is_some() {
            return Err(ElevationError::Refused);
        }
        check_stand_in(&program).map_err(|why| ElevationError::StandIn(program.clone(), why))?;
        self.argv[0] = program.into_os_string();
        self.sandbox = Some(sandbox);
        Ok(self)
    }

    /// Test builds: a launch no check made, for the tests of the checks
    /// the execution seam makes again.
    #[cfg(test)]
    pub fn unchecked(argv: Vec<OsString>, sandbox: Option<PathBuf>) -> Self {
        Self {
            argv,
            sandbox,
            fake_env: Vec::new(),
        }
    }
}

/// An entry point's installed path.
pub fn entry_point(family: Family) -> PathBuf {
    Path::new(ENTRY_DIR).join(family.program())
}

/// `[program, entry point]`, the whole argv.
fn argv(program: &Path, family: Family) -> Vec<OsString> {
    vec![program.into(), entry_point(family).into()]
}

/// What a build is given for [`decide`]: no test override, or one (in a
/// debug build, either of the stand-in's variables; in a release build, any
/// `HYPRNUX_STORE_*` variable).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Given {
    Nothing,
    Override,
}

/// Which way [`decide`] takes, before a stand-in is checked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Way {
    Refuse,
    Pkexec,
    StandIn,
}

/// The table of the module's doc, pure: `test` is `cfg!(test)`, `debug`
/// `cfg!(debug_assertions)`, `pkexec` `cfg!(feature = "pkexec")`. A test
/// refuses whatever it is given; an override is the stand-in in a debug
/// build and a refusal in a release one, never the real pkexec.
pub(crate) const fn decide(test: bool, debug: bool, pkexec: bool, given: Given) -> Way {
    match (test, debug, given) {
        (true, _, _) => Way::Refuse,
        (false, true, Given::Nothing) => Way::Pkexec,
        (false, true, Given::Override) => Way::StandIn,
        (false, false, Given::Nothing) if pkexec => Way::Pkexec,
        (false, false, _) => Way::Refuse,
    }
}

#[cfg(test)]
thread_local! {
    /// [`Elevation::from_env`]'s calls on this thread.
    static FROM_ENV_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl Elevation {
    /// Test builds, debug or release: [`Self::Refuse`], whatever is set.
    /// Nothing is read.
    #[cfg(test)]
    pub fn from_env() -> Self {
        FROM_ENV_CALLS.with(|calls| calls.set(calls.get() + 1));
        Self::Refuse
    }

    /// How many times this thread called [`Self::from_env`]: a test proves
    /// a path never reads the elevation (the simulation's, debug only).
    #[cfg(all(test, debug_assertions))]
    pub fn from_env_calls() -> usize {
        FROM_ENV_CALLS.with(std::cell::Cell::get)
    }

    /// Debug builds: the real pkexec with neither variable, else the
    /// stand-in of `HYPRNUX_STORE_ELEVATE_CMD` and `HYPRNUX_STORE_ROOT`
    /// ([`Self::from_vars`]), saying on stderr what it uses or why it
    /// refuses.
    #[cfg(all(debug_assertions, not(test)))]
    pub fn from_env() -> Self {
        let (elevation, note) = Self::from_vars(
            std::env::var_os(COMMAND_VARIABLE),
            std::env::var_os(SANDBOX_VARIABLE),
        );
        if let Some(note) = note {
            eprintln!("hyprnux-store: {note}");
        }
        elevation
    }

    /// Release builds: [`Self::release`], refusing with a warning when a
    /// test override is set.
    #[cfg(all(not(debug_assertions), not(test)))]
    pub fn from_env() -> Self {
        let overridden = std::env::vars_os().any(|(name, _)| is_override(&name));
        if overridden {
            eprintln!(
                "hyprnux-store: test overrides only work in a debug build; \
                 nothing will ask for a password in this run"
            );
        }
        Self::release(overridden)
    }

    /// A release build's elevation ([`decide`]): [`Self::Refuse`] when a
    /// test override is set or while [`RELEASE_PKEXEC`] is off, else
    /// [`Self::Pkexec`].
    #[cfg(not(debug_assertions))]
    pub fn release(overridden: bool) -> Self {
        let given = if overridden {
            Given::Override
        } else {
            Given::Nothing
        };
        match decide(false, false, RELEASE_PKEXEC, given) {
            Way::Pkexec => Self::Pkexec,
            Way::Refuse | Way::StandIn => Self::Refuse,
        }
    }

    /// A debug build's elevation from the two variables ([`decide`]), and
    /// what to say about it: nothing set is [`Self::Pkexec`], as the
    /// package, without a word; the stand-in when both are absolute and it
    /// passes [`check_stand_in`]; anything else [`Self::Refuse`] and why,
    /// never the real pkexec.
    #[cfg(debug_assertions)]
    pub fn from_vars(
        command: Option<OsString>,
        sandbox: Option<OsString>,
    ) -> (Self, Option<String>) {
        let refuse = |why: String| {
            (
                Self::Refuse,
                Some(format!(
                    "{why}; nothing will ask for a password in this run"
                )),
            )
        };
        let given = if command.is_none() && sandbox.is_none() {
            Given::Nothing
        } else {
            Given::Override
        };
        match decide(false, true, cfg!(feature = "pkexec"), given) {
            Way::Pkexec => return (Self::Pkexec, None),
            Way::Refuse => return refuse("this build takes no override".to_string()),
            Way::StandIn => {}
        }
        let (command, sandbox) = match (command, sandbox) {
            (Some(command), Some(sandbox)) => (PathBuf::from(command), PathBuf::from(sandbox)),
            _ => {
                return refuse(format!(
                    "{COMMAND_VARIABLE} and {SANDBOX_VARIABLE} go together"
                ))
            }
        };
        if !sandbox.is_absolute() {
            return refuse(format!("{SANDBOX_VARIABLE} is not an absolute path"));
        }
        let note = format!("using a test stand-in for pkexec: {}", command.display());
        match Self::stand_in(command, sandbox) {
            Ok(elevation) => (elevation, Some(note)),
            Err(why) => refuse(why.to_string()),
        }
    }

    /// The sandbox of the stand-in the environment asks for, without a word
    /// on stderr: `Some` only in a debug build with both variables set and
    /// accepted ([`Self::from_vars`]), `None` in every other case.
    #[cfg(all(debug_assertions, not(test)))]
    pub fn stand_in_sandbox() -> Option<PathBuf> {
        let (elevation, _) = Self::from_vars(
            std::env::var_os(COMMAND_VARIABLE),
            std::env::var_os(SANDBOX_VARIABLE),
        );
        match elevation {
            Self::Helper { sandbox, .. } => Some(sandbox),
            _ => None,
        }
    }

    /// The stand-in `program` with `sandbox`, once [`check_stand_in`]
    /// passes.
    #[cfg(any(test, debug_assertions))]
    pub fn stand_in(program: PathBuf, sandbox: PathBuf) -> Result<Self, ElevationError> {
        check_stand_in(&program).map_err(|why| ElevationError::StandIn(program.clone(), why))?;
        Ok(Self::Helper { program, sandbox })
    }

    /// Whether the old AUR build flow's entry points this elevation would
    /// start are not installed: the system's for [`Self::Pkexec`]
    /// ([`aur_build_installed`]), the sandbox's for the stand-in (a sandbox
    /// that cannot be used counts as missing). [`Self::Refuse`] starts
    /// nothing, so nothing is missing: its launch refuses on its own.
    /// Nothing is started.
    pub fn aur_build_missing(&self) -> bool {
        match self {
            Self::Pkexec => !aur_build_installed(),
            #[cfg(any(test, debug_assertions))]
            Self::Helper { sandbox, .. } => HelperRoot::sandbox_as_user(sandbox)
                .is_none_or(|root| !aur_build_installed_in(&root)),
            Self::Refuse => false,
        }
    }

    /// Whether the `install-aur` entry point this elevation would start is
    /// not installed, read as [`Self::aur_build_missing`] reads its own
    /// ([`install_aur_installed`]). Nothing is started.
    pub fn install_aur_missing(&self) -> bool {
        match self {
            Self::Pkexec => !install_aur_installed(),
            #[cfg(any(test, debug_assertions))]
            Self::Helper { sandbox, .. } => HelperRoot::sandbox_as_user(sandbox)
                .is_none_or(|root| !install_aur_installed_in(&root)),
            Self::Refuse => false,
        }
    }

    /// How to start `family`'s entry point, checked now: `pkexec` once the
    /// installed entry point passes [`check_entry_point`], the stand-in
    /// once it passes [`check_stand_in`] again; [`Self::Refuse`] refuses.
    /// Nothing is started here.
    pub fn launch(&self, family: Family) -> Result<Launch, ElevationError> {
        self.launch_in(&HelperRoot::system(), family)
    }

    /// [`Self::launch`] with the entry point looked up under `root`: always
    /// the system's, but in a test.
    fn launch_in(&self, root: &HelperRoot, family: Family) -> Result<Launch, ElevationError> {
        match self {
            Self::Pkexec => {
                check_entry_point(root, family)?;
                Ok(Launch {
                    argv: argv(Path::new(PKEXEC), family),
                    #[cfg(any(test, debug_assertions))]
                    sandbox: None,
                    #[cfg(test)]
                    fake_env: Vec::new(),
                })
            }
            #[cfg(any(test, debug_assertions))]
            Self::Helper { program, sandbox } => {
                check_stand_in(program)
                    .map_err(|why| ElevationError::StandIn(program.clone(), why))?;
                Ok(Launch {
                    argv: argv(program, family),
                    sandbox: Some(sandbox.clone()),
                    #[cfg(test)]
                    fake_env: Vec::new(),
                })
            }
            Self::Refuse => Err(ElevationError::Refused),
        }
    }
}

/// How the entry point is opened for its check: never through a link,
/// never blocking on a FIFO, never inherited by a child.
const ENTRY_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::NOFOLLOW)
    .union(OFlags::NONBLOCK)
    .union(OFlags::NOCTTY)
    .union(OFlags::CLOEXEC);

/// Whether `family`'s entry point may run as root: every folder from `/`
/// to [`ENTRY_DIR`] is opened by `openat` with `O_NOFOLLOW` and held, on
/// its `fstat`, to `hyprnux-policy`'s owner and write-bit rule
/// ([`HelperRoot::open_dir`]), then the entry point from that folder's
/// descriptor: present, not a link, a regular file, owned by root, no
/// group or other write.
fn check_entry_point(root: &HelperRoot, family: Family) -> Result<(), ElevationError> {
    let dir = root
        .open_dir(Path::new(ENTRY_DIR))
        .map_err(ElevationError::Folder)?;
    let here = root.base().join(&ENTRY_DIR[1..]).join(family.program());
    let fd = rustix::fs::openat(&dir, family.program(), ENTRY_FLAGS, Mode::empty()).map_err(
        |errno| match errno {
            Errno::NOENT => ElevationError::Missing(here.clone()),
            Errno::LOOP => ElevationError::Symlink(here.clone()),
            errno => ElevationError::Io(here.clone(), errno.raw_os_error()),
        },
    )?;
    let stat =
        rustix::fs::fstat(&fd).map_err(|e| ElevationError::Io(here.clone(), e.raw_os_error()))?;
    check_entry_stat(&here, &stat, root.owner())
}

/// The entry point's own rule, on its `fstat`: a regular file, owned by
/// `owner`, no group or other write.
fn check_entry_stat(here: &Path, stat: &Stat, owner: u32) -> Result<(), ElevationError> {
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
        return Err(ElevationError::NotARegularFile(here.to_owned()));
    }
    owned_and_not_writable(stat, owner)
        .map_err(|why| ElevationError::Untrusted(here.to_owned(), why))
}

/// Whether `program` may stand in for `pkexec`: an absolute path that
/// resolves to a regular file, neither named nor resolving to one of the
/// [`ELEVATION_TOOLS`], not the same file as any of them as installed in
/// `/usr/bin` (a hard link, or `run0`'s own link), and neither setuid nor
/// setgid. A stand-in that cannot be checked is refused.
#[cfg(any(test, debug_assertions))]
pub(crate) fn check_stand_in(program: &Path) -> Result<(), StandInRefused> {
    use std::os::unix::fs::MetadataExt;
    if !program.is_absolute() {
        return Err(StandInRefused::Relative);
    }
    let named_tool = |path: &Path| {
        path.file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| ELEVATION_TOOLS.contains(&name))
    };
    if named_tool(program) {
        return Err(StandInRefused::ElevationTool);
    }
    let resolved = program
        .canonicalize()
        .map_err(|_| StandInRefused::Unresolved)?;
    if named_tool(&resolved) || resolved == Path::new(PKEXEC) {
        return Err(StandInRefused::ElevationTool);
    }
    let meta = std::fs::metadata(&resolved).map_err(|_| StandInRefused::Unresolved)?;
    if !meta.is_file() {
        return Err(StandInRefused::NotARegularFile);
    }
    let is_installed_tool = ELEVATION_TOOLS.iter().any(|tool| {
        std::fs::metadata(Path::new("/usr/bin").join(tool))
            .is_ok_and(|real| (real.dev(), real.ino()) == (meta.dev(), meta.ino()))
    });
    if is_installed_tool {
        return Err(StandInRefused::ElevationTool);
    }
    if meta.mode() & 0o6000 != 0 {
        return Err(StandInRefused::SetId);
    }
    Ok(())
}

// By its path: the helper's binaries include this file from `src/bin/`.
#[cfg(test)]
#[path = "elevation/tests.rs"]
mod tests;
