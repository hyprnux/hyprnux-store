//! Settings' Sources page, opened from the store's Sources screen
//!: « Gérer les sources ».
//!
//! One typed entry point, [`Exec::open_settings_sources`], starts
//! `/usr/bin/hyprnux-settings` with the fixed argv [`SETTINGS_SOURCES_ARGS`]
//! and nothing else: no shell, no argument from data, no elevation, no
//! network. It goes through the parent's one [`ChildCommand`] (descriptor
//! hardening, `/` as its working directory), in a session of its own with
//! its signals reset, stdin, stdout and stderr on `/dev/null`: nothing it
//! prints is read. Its environment is `PATH=/usr/bin` and the session's own
//! variables of [`SESSION_VARIABLES`] (its display, bus, folders and
//! language), each taken from the store's environment only when it is set,
//! not empty and at most [`SESSION_VALUE_MAX`] bytes, and never `LC_ALL=C`:
//! Settings is a window of the person's session, not a read.
//!
//! **Detached.** The window never waits for it: a thread of its own waits
//! for its end (a blocking `wait`, no timer), so it is reaped, and it
//! outlives a store that closes first. **One at a time**: while the Settings
//! the store started still runs, another press starts nothing
//! ([`SettingsOpenError::StillOpen`]).
//!
//! **Absent, it refuses.** No regular executable file at its path is
//! [`SettingsOpenError::Missing`], before anything starts; the Sources
//! screen then has no button, only its plain text. A fixture runner records
//! the start and starts nothing (or answers « missing » when it was given
//! [`ExecError::Missing`] for the program); the refusing runner starts
//! nothing; the stand-in runner starts `<sandbox>/usr/bin/hyprnux-settings`
//! the same way. A test never starts the real Settings: [`Exec::real`]
//! panics in a test build.

use std::ffi::OsString;
use std::io;
use std::path::Path;
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::PoisonError;

#[cfg(any(test, debug_assertions))]
use super::FixtureExec;
use super::{ChildCommand, Exec, ExecError, Program, SpawnError};

/// The one argv Settings is started with, after the program: its Sources
/// page (`settings.d/hyprnux-store/sources.json`, page `store-sources`).
pub const SETTINGS_SOURCES_ARGS: [&str; 2] = ["--page", "store-sources"];

/// The session's variables Settings is given, when the store has them: its
/// display and compositor, its bus, its folders, its language. No other
/// variable reaches it (no proxy, no `WAYLAND_APP_ID`, no QA variable).
pub const SESSION_VARIABLES: [&str; 20] = [
    "HOME",
    "USER",
    "LOGNAME",
    "XDG_RUNTIME_DIR",
    "WAYLAND_DISPLAY",
    "DISPLAY",
    "DBUS_SESSION_BUS_ADDRESS",
    "HYPRLAND_INSTANCE_SIGNATURE",
    "XDG_CURRENT_DESKTOP",
    "XDG_SESSION_TYPE",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_STATE_HOME",
    "XDG_CACHE_HOME",
    "XDG_CONFIG_DIRS",
    "XDG_DATA_DIRS",
    "LANG",
    "LANGUAGE",
    "LC_MESSAGES",
    "LC_ALL",
];

/// The longest value of a session variable passed on, in bytes
/// (`PATH_MAX`): a longer one is dropped, never cut.
pub const SESSION_VALUE_MAX: usize = 4096;

/// Set while the Settings the store started runs.
static SETTINGS_OPEN: AtomicBool = AtomicBool::new(false);

/// Why Settings did not open.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SettingsOpenError {
    /// Not there, or not a regular executable file: nothing started.
    #[error("{} is missing", Program::HyprnuxSettings.path())]
    Missing,
    /// The Settings the store started is still open: nothing started.
    #[error("the Settings window the store opened is still open")]
    StillOpen,
    /// It did not start, or this runner starts nothing.
    #[error(transparent)]
    NotStarted(ExecError),
}

impl Exec {
    /// Whether Settings can be started here: its program is there (a
    /// file check, nothing started; see [`Exec::has_program`]).
    pub fn has_settings(&self) -> bool {
        self.has_program(Program::HyprnuxSettings)
    }

    /// Starts Settings on its Sources page and returns at once: see the
    /// module. The real runner starts `/usr/bin/hyprnux-settings`, the
    /// stand-in runner its stand-in; a fixture runner records it and starts
    /// nothing; the refusing runner starts nothing.
    pub fn open_settings_sources(&self) -> Result<(), SettingsOpenError> {
        match self {
            Self::Real(_) => {
                if !self.has_settings() {
                    return Err(SettingsOpenError::Missing);
                }
                let path = Path::new(Program::HyprnuxSettings.path());
                let variables = session_variables(|name| std::env::var_os(name));
                start_and_reap(path, &variables, &SETTINGS_OPEN).map(drop)
            }
            #[cfg(any(test, debug_assertions))]
            Self::Fixture(fixture) => fixture.open_settings(),
            #[cfg(any(test, debug_assertions))]
            Self::StandIn(stand_in) => {
                let path = stand_in
                    .checked(Program::HyprnuxSettings)
                    .map_err(|_| SettingsOpenError::Missing)?;
                let variables = session_variables(|name| std::env::var_os(name));
                start_and_reap(&path, &variables, &SETTINGS_OPEN).map(drop)
            }
            Self::Refuse => Err(SettingsOpenError::NotStarted(ExecError::Refused(
                "this runner starts nothing (Settings)".to_string(),
            ))),
        }
    }
}

#[cfg(any(test, debug_assertions))]
impl FixtureExec {
    /// A start of Settings: « missing » when it was given
    /// [`ExecError::Missing`] for the program, else recorded and answered
    /// as started. Nothing starts.
    fn open_settings(&self) -> Result<(), SettingsOpenError> {
        if self.declares_missing(Program::HyprnuxSettings) {
            return Err(SettingsOpenError::Missing);
        }
        let mut argv = vec![OsString::from(Program::HyprnuxSettings.path())];
        argv.extend(SETTINGS_SOURCES_ARGS.iter().map(OsString::from));
        self.settings_opened
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(argv);
        Ok(())
    }

    /// The same runner, with Settings missing: every start answers
    /// [`SettingsOpenError::Missing`] and [`Exec::has_settings`] is false.
    #[cfg(test)]
    pub fn without_settings(self) -> Self {
        self.answering(
            super::Call {
                program: Program::HyprnuxSettings,
                args: &[],
                class: super::CallClass::LocalRead,
                limits: super::QUERY_LIMITS,
            },
            super::FixtureAnswer::Error(ExecError::Missing(Program::HyprnuxSettings)),
        )
    }

    /// Every start of Settings it answered as started, program first.
    #[cfg(test)]
    pub fn settings_opened(&self) -> Vec<Vec<OsString>> {
        self.settings_opened
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

/// The variables of [`SESSION_VARIABLES`] that `get` gives, in that order:
/// set, not empty, at most [`SESSION_VALUE_MAX`] bytes. Any other is left
/// out, never repaired.
pub(super) fn session_variables(
    get: impl Fn(&str) -> Option<OsString>,
) -> Vec<(&'static str, OsString)> {
    SESSION_VARIABLES
        .iter()
        .filter_map(|name| {
            let value = get(name)?;
            let usable = !value.is_empty() && value.len() <= SESSION_VALUE_MAX;
            usable.then_some((*name, value))
        })
        .collect()
}

/// Starts `path` with [`SETTINGS_SOURCES_ARGS`] and `variables`, then a
/// thread that waits for its end and clears `open`; the thread's handle,
/// which the window drops (a test joins it). Nothing starts while `open`
/// is set.
fn start_and_reap(
    path: &Path,
    variables: &[(&'static str, OsString)],
    open: &'static AtomicBool,
) -> Result<std::thread::JoinHandle<()>, SettingsOpenError> {
    if open.swap(true, Ordering::AcqRel) {
        return Err(SettingsOpenError::StillOpen);
    }
    let mut child = match start(path, variables) {
        Ok(child) => child,
        Err(why) => {
            open.store(false, Ordering::Release);
            return Err(why);
        }
    };
    let pid = child.id();
    std::thread::Builder::new()
        .name("hyprnux-store-settings".into())
        .spawn(move || {
            if let Err(why) = child.wait() {
                eprintln!("hyprnux-store: Settings (pid {pid}) could not be waited for: {why}");
            }
            open.store(false, Ordering::Release);
        })
        .map_err(|why| {
            // Settings runs; only its reaping is lost (it is reaped when the
            // store ends). The next press may start another.
            eprintln!(
                "hyprnux-store: Settings (pid {pid}) runs, but no thread waits for it: {why}"
            );
            open.store(false, Ordering::Release);
            SettingsOpenError::NotStarted(ExecError::Spawn(SpawnError::from(&why)))
        })
}

/// Starts `path` with [`SETTINGS_SOURCES_ARGS`] and `variables`: a session
/// of its own, its signals reset, nothing on its standard streams.
fn start(path: &Path, variables: &[(&'static str, OsString)]) -> Result<Child, SettingsOpenError> {
    ChildCommand::new(path)
        .args(SETTINGS_SOURCES_ARGS)
        .session_env(variables)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .new_session()
        .spawn()
        .map_err(|why| match why.kind() {
            io::ErrorKind::NotFound => SettingsOpenError::Missing,
            _ => SettingsOpenError::NotStarted(ExecError::Spawn(SpawnError::from(why))),
        })
}

#[cfg(test)]
#[path = "process_settings/tests.rs"]
mod tests;
