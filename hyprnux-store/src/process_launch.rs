//! Opening an installed app: the Store's « Ouvrir ».
//!
//! One typed entry point, [`Exec::launch`], starts an app of the person's
//! session from a [`LaunchTarget`] and nothing else: a launcher file of
//! `/usr/share/applications` (pacman, AUR) or a Flatpak app with the
//! installation it is installed in. No shell, no `PATH` lookup, no string
//! built from catalog text: a target holds a [`DesktopFileName`] or a
//! validated app ref, and its argv is made from those alone, then read back
//! and held to the same shape again ([`check_argv`]) before anything starts.
//!
//! The app is started by the person's own service manager, as a transient
//! service, so that it gets the session's environment (not the reduced one
//! of the Store), outlives the Store's window, and stays alive even when
//! `gio` ends after it handed the app over:
//!
//! ```text
//! /usr/bin/systemd-run --user --collect --quiet --service-type=exec \
//!     --property=ExitType=cgroup --slice=app-graphical.slice -- <program> <args>
//! ```
//!
//! - `--user`: the person's manager, never the system's. This entry has no
//!   other scope; `Program::SystemdRun`'s other uses (the root helper's
//!   units) are checked by their own shapes, which this argv is not.
//! - `--service-type=exec`: `systemd-run` returns once the program was
//!   executed, so a program that cannot start is reported.
//! - `--property=ExitType=cgroup`: the unit lives as long as any process of
//!   the app does, whatever `gio` does after it launched it.
//! - `--collect`: the unit is unloaded when it ends, failed or not.
//! - `--quiet`: nothing is printed on success.
//!
//! The programs are `/usr/bin/gio launch <file>` for a launcher file, and
//! `/usr/bin/flatpak run --user|--system <ref>` for a Flatpak app (the ref
//! always starts with `app/`, so it cannot be read as an option). The launcher
//! file must be an ordinary file at the moment of the launch: a missing file,
//! a link or a folder refuses it.
//!
//! The environment of `systemd-run` is `PATH=/usr/bin`, `LC_ALL=C`, and the
//! two variables it needs to reach the person's manager, `XDG_RUNTIME_DIR`
//! and `DBUS_SESSION_BUS_ADDRESS` (each taken from the Store's environment
//! when set, not empty and at most [`SESSION_VALUE_MAX`] bytes). Without
//! `XDG_RUNTIME_DIR` there is no session to start the app in:
//! [`LaunchError::NoSession`]. stdin is `/dev/null`, its output is bounded
//! and the wait is [`LAUNCH_TIMEOUT`]. No elevation, no network.
//!
//! Nothing here falls back: a missing program, an absent manager or a
//! failure is a typed [`LaunchError`], never another way to start the app. A
//! fixture runner records the argv and starts nothing (and, when given a
//! folder, holds the launcher file to the same check); the refusing runner
//! starts nothing; the stand-in runner starts `<sandbox>/usr/bin/systemd-run`
//! and checks the launcher file under the sandbox. [`Exec::real`] panics in a
//! test build, so a test never opens an app.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::settings::SESSION_VALUE_MAX;
#[cfg(any(test, debug_assertions))]
use super::FixtureExec;
use super::{run_bounded_env, Exec, ExecError, ExitKind, Limits, Program};
use crate::ident::DesktopFileName;
#[cfg(feature = "net")]
use crate::ident::{FlatpakInstallation, FlatpakKind, FlatpakRef};
#[cfg(any(test, debug_assertions))]
use std::sync::PoisonError;

/// Where the launcher files are: the only folder a [`DesktopFileName`] names
/// a file in.
pub const APPLICATIONS_DIR: &str = "/usr/share/applications";

/// The options of `systemd-run` before the program, in order, `--` last.
pub const SYSTEMD_RUN_ARGS: [&str; 7] = [
    "--user",
    "--collect",
    "--quiet",
    "--service-type=exec",
    "--property=ExitType=cgroup",
    "--slice=app-graphical.slice",
    "--",
];

/// The session variables `systemd-run` is given besides `PATH` and
/// `LC_ALL`, to reach the person's manager.
pub const LAUNCH_VARIABLES: [&str; 2] = ["XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS"];

/// How long the start of the unit may take: `systemd-run` returns as soon as
/// the program was executed.
pub const LAUNCH_TIMEOUT: Duration = Duration::from_secs(10);

/// What `systemd-run` may print: a line or two on a failure.
const LAUNCH_LIMITS: Limits = Limits {
    timeout: LAUNCH_TIMEOUT,
    stdout_max: 4 * 1024,
    stderr_max: 4 * 1024,
};

/// The longest failure detail kept, in characters.
pub const DETAIL_MAX: usize = 200;

/// What to open: a launcher file, or a Flatpak app in its installation. Only
/// these values reach an argv.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchTarget {
    /// `gio launch /usr/share/applications/<name>`.
    Desktop(DesktopFileName),
    /// `flatpak run --user|--system <ref>`.
    #[cfg(feature = "net")]
    Flatpak {
        installation: FlatpakInstallation,
        reference: FlatpakRef,
    },
}

/// Why an app did not open.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LaunchError {
    /// A runtime's ref: only an app opens.
    #[error("a runtime is not an app: nothing to open")]
    NotAnApp,
    /// The argv is none of the launch shapes (read back from its parts).
    #[error("the argv is not one of the launch shapes")]
    NotAShape,
    /// The launcher file is missing, or is not an ordinary file.
    #[error("the launcher file is missing or is not an ordinary file")]
    NoLauncherFile,
    /// A program it needs is not there: `systemd-run`, `gio` or `flatpak`.
    #[error("{} is missing", .0.path())]
    Missing(Program),
    /// No `XDG_RUNTIME_DIR`: no user session to start the app in.
    #[error("there is no user session to start the app in")]
    NoSession,
    /// `systemd-run` ended without success: the person's manager refused it,
    /// or is not running. `detail` is the first line it printed, bounded.
    #[error("the user's service manager did not start it ({status:?}): {detail}")]
    Failed { status: ExitKind, detail: String },
    /// It did not start, or this runner starts nothing.
    #[error(transparent)]
    NotStarted(ExecError),
}

impl LaunchError {
    /// An [`ExecError`] as this one: a program missing is that.
    fn from_exec(why: ExecError) -> Self {
        match why {
            ExecError::Missing(program) => Self::Missing(program),
            other => Self::NotStarted(other),
        }
    }
}

impl LaunchTarget {
    /// A Flatpak app of `installation`. A runtime's ref is refused: only
    /// apps open.
    #[cfg(feature = "net")]
    pub fn flatpak(
        installation: FlatpakInstallation,
        reference: FlatpakRef,
    ) -> Result<Self, LaunchError> {
        if reference.kind() != FlatpakKind::App {
            return Err(LaunchError::NotAnApp);
        }
        Ok(Self::Flatpak {
            installation,
            reference,
        })
    }

    /// The program `systemd-run` starts.
    pub fn program(&self) -> Program {
        match self {
            Self::Desktop(_) => Program::Gio,
            #[cfg(feature = "net")]
            Self::Flatpak { .. } => Program::Flatpak,
        }
    }

    /// The whole argv, `systemd-run` first.
    pub fn argv(&self) -> Vec<String> {
        let mut argv = vec![Program::SystemdRun.path().to_string()];
        argv.extend(SYSTEMD_RUN_ARGS.iter().map(|word| (*word).to_string()));
        argv.push(self.program().path().to_string());
        match self {
            Self::Desktop(name) => {
                argv.push("launch".to_string());
                argv.push(format!("{APPLICATIONS_DIR}/{name}"));
            }
            #[cfg(feature = "net")]
            Self::Flatpak {
                installation,
                reference,
            } => {
                argv.push("run".to_string());
                argv.push(
                    match installation {
                        FlatpakInstallation::User => "--user",
                        FlatpakInstallation::System => "--system",
                    }
                    .to_string(),
                );
                argv.push(reference.to_string());
            }
        }
        argv
    }

    /// Whether the launcher file is an ordinary file under `base` (`/` for
    /// the real system): not missing, not a link, not a folder. A Flatpak app
    /// has no file.
    fn check_file(&self, base: &Path) -> Result<(), LaunchError> {
        match self {
            Self::Desktop(name) => {
                let path = base
                    .join(APPLICATIONS_DIR.trim_start_matches('/'))
                    .join(name.as_str());
                match std::fs::symlink_metadata(path) {
                    Ok(meta) if meta.file_type().is_file() => Ok(()),
                    _ => Err(LaunchError::NoLauncherFile),
                }
            }
            #[cfg(feature = "net")]
            Self::Flatpak { .. } => Ok(()),
        }
    }
}

/// The target `argv` is, read back from its parts. Only a guess:
/// the target's own argv must then equal `argv`, part for part, so no word
/// more, less or other passes. Never a `--system` run of the user's entry, a
/// runtime, or a path outside [`APPLICATIONS_DIR`].
pub(super) fn check_argv(argv: &[String]) -> Result<LaunchTarget, LaunchError> {
    let words: Vec<&str> = argv.iter().map(String::as_str).collect();
    let [run, rest @ ..] = words.as_slice() else {
        return Err(LaunchError::NotAShape);
    };
    let options = SYSTEMD_RUN_ARGS.len();
    let shaped = *run == Program::SystemdRun.path()
        && rest.len() >= options
        && rest[..options] == SYSTEMD_RUN_ARGS[..];
    if !shaped {
        return Err(LaunchError::NotAShape);
    }
    let target = match &rest[options..] {
        [program, "launch", file] if *program == Program::Gio.path() => {
            let name = file
                .strip_prefix(APPLICATIONS_DIR)
                .and_then(|name| name.strip_prefix('/'))
                .and_then(|name| name.parse::<DesktopFileName>().ok())
                .ok_or(LaunchError::NotAShape)?;
            LaunchTarget::Desktop(name)
        }
        #[cfg(feature = "net")]
        [program, "run", scope, reference] if *program == Program::Flatpak.path() => {
            let installation = match *scope {
                "--user" => FlatpakInstallation::User,
                "--system" => FlatpakInstallation::System,
                _ => return Err(LaunchError::NotAShape),
            };
            let reference = reference
                .parse::<FlatpakRef>()
                .map_err(|_| LaunchError::NotAShape)?;
            LaunchTarget::flatpak(installation, reference).map_err(|_| LaunchError::NotAShape)?
        }
        _ => return Err(LaunchError::NotAShape),
    };
    if target.argv() == argv {
        Ok(target)
    } else {
        Err(LaunchError::NotAShape)
    }
}

/// The variables of [`LAUNCH_VARIABLES`] that `get` gives, each set, not
/// empty and at most [`SESSION_VALUE_MAX`] bytes; `None` without a usable
/// `XDG_RUNTIME_DIR` (an absolute path): there is no session. The bus
/// address is optional. Any other is left out, never repaired.
pub(super) fn launch_variables(
    get: impl Fn(&str) -> Option<OsString>,
) -> Option<Vec<(&'static str, OsString)>> {
    let usable = |value: &OsString| !value.is_empty() && value.len() <= SESSION_VALUE_MAX;
    let [runtime, bus] = LAUNCH_VARIABLES;
    let runtime_dir =
        get(runtime).filter(|value| usable(value) && Path::new(value).is_absolute())?;
    let mut variables = vec![(runtime, runtime_dir)];
    if let Some(address) = get(bus).filter(usable) {
        variables.push((bus, address));
    }
    Some(variables)
}

/// The first line `systemd-run` printed, without control characters, at most
/// [`DETAIL_MAX`] characters: shown in Advanced only.
fn detail(stderr: &[u8]) -> String {
    String::from_utf8_lossy(stderr)
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or_default()
        .chars()
        .filter(|c| !c.is_control())
        .take(DETAIL_MAX)
        .collect()
}

/// Runs `systemd-run` at `path` with `argv` (its own first part dropped) and
/// the session variables, and waits for it within [`LAUNCH_LIMITS`].
fn start(
    path: &Path,
    argv: &[String],
    get: impl Fn(&str) -> Option<OsString>,
) -> Result<(), LaunchError> {
    let variables = launch_variables(get).ok_or(LaunchError::NoSession)?;
    let env: Vec<(&str, PathBuf)> = variables
        .into_iter()
        .map(|(name, value)| (name, PathBuf::from(value)))
        .collect();
    let output = run_bounded_env(
        path,
        Program::SystemdRun,
        &argv[1..],
        LAUNCH_LIMITS,
        None,
        true,
        &env,
        |_| {},
    )
    .map_err(LaunchError::from_exec)?;
    if output.status.is_success() {
        Ok(())
    } else {
        Err(LaunchError::Failed {
            status: output.status,
            detail: detail(&output.stderr),
        })
    }
}

impl Exec {
    /// Opens the app `target` names, in the person's session: see the module.
    /// Returns once the person's manager has started it. The real runner
    /// starts `/usr/bin/systemd-run`, the stand-in runner its stand-in; a
    /// fixture runner records the argv and starts nothing; the refusing
    /// runner starts nothing.
    pub fn launch(&self, target: &LaunchTarget) -> Result<(), LaunchError> {
        self.launch_with(target, |name| std::env::var_os(name))
    }

    /// [`launch`](Self::launch) with the Store's environment given by `get`
    /// (a test's own).
    pub(super) fn launch_with(
        &self,
        target: &LaunchTarget,
        get: impl Fn(&str) -> Option<OsString>,
    ) -> Result<(), LaunchError> {
        let argv = target.argv();
        check_argv(&argv)?;
        match self {
            Self::Real(_) => {
                let program = target.program();
                if !self.has_program(program) {
                    return Err(LaunchError::Missing(program));
                }
                target.check_file(Path::new("/"))?;
                start(Path::new(Program::SystemdRun.path()), &argv, get)
            }
            #[cfg(any(test, debug_assertions))]
            Self::Fixture(fixture) => fixture.launch(target, &argv),
            #[cfg(any(test, debug_assertions))]
            Self::StandIn(stand_in) => {
                target.check_file(&stand_in.base)?;
                let path = stand_in
                    .checked(Program::SystemdRun)
                    .map_err(LaunchError::from_exec)?;
                start(&path, &argv, get)
            }
            Self::Refuse => Err(LaunchError::NotStarted(ExecError::Refused(
                "this runner starts nothing (an app)".to_string(),
            ))),
        }
    }
}

#[cfg(any(test, debug_assertions))]
impl FixtureExec {
    /// A launch: « missing » when it was given [`ExecError::Missing`] for
    /// `systemd-run` or the program, the launcher file held to the same
    /// check under the folder of [`launching_under`](Self::launching_under)
    /// when it was given one, else recorded and answered as started.
    /// Nothing starts.
    fn launch(&self, target: &LaunchTarget, argv: &[String]) -> Result<(), LaunchError> {
        for program in [Program::SystemdRun, target.program()] {
            if self.declares_missing(program) {
                return Err(LaunchError::Missing(program));
            }
        }
        if let Some(root) = &self.launch_root {
            target.check_file(root)?;
        }
        self.launched
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(argv.iter().map(OsString::from).collect());
        Ok(())
    }

    /// The same runner, holding a launcher file to the check of the real
    /// one under `root` (a sandbox standing in for `/`).
    #[cfg(test)]
    pub fn launching_under(mut self, root: impl Into<PathBuf>) -> Self {
        self.launch_root = Some(root.into());
        self
    }

    /// The same runner, with `program` missing: every launch answers
    /// [`LaunchError::Missing`].
    #[cfg(test)]
    pub fn without_program(self, program: Program) -> Self {
        self.answering(
            super::Call {
                program,
                args: &[],
                class: super::CallClass::LocalRead,
                limits: super::QUERY_LIMITS,
            },
            super::FixtureAnswer::Error(ExecError::Missing(program)),
        )
    }

    /// Every launch it answered as started, `systemd-run` first.
    #[cfg(test)]
    pub fn launched(&self) -> Vec<Vec<OsString>> {
        self.launched
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

#[cfg(test)]
#[path = "process_launch/tests.rs"]
mod tests;
