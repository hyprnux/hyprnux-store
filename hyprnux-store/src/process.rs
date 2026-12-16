//! The execution seam: the only place the store starts a process
//! (`clippy.toml` bans `std::process::Command::new` elsewhere, and a test
//! checks that no other file of `src/` names it). A process starts only
//! through [`ChildCommand`], which hardens every child last.
//! Design: `docs/architecture.md` section 3.
//!
//! Four kinds of runs:
//!
//! - **A local read** ([`Call`]): `pacman-conf`, with fixed arguments,
//!   waited for within its limits ([`Exec::run`]); `gpgv` the same way,
//!   with its two inputs ([`Exec::run_with_input`]).
//! - **A user query** ([`Query`]): pacman as the user, in print mode on the
//!   private copy of the databases, an [`Argv`] of a builder that
//!   [`check_argv`] passes for one of [`USER_QUERY_STAGES`]; waited for
//!   within [`QUERY_LIMITS`] like a call ([`Exec::query`]).
//! - **A root pacman run** ([`Mutation`]): the root helper's own argvs,
//!   built by the typed builders of `src/backend/pacman/argv/` and passed
//!   again through [`check_argv_for`] with the helper's transaction id. The
//!   caller drives it event by event ([`Exec::start`], [`RunningMutation`]).
//! - **The root helper** ([`start_helper`], [`HelperProcess`]): the app's
//!   one way to root, `/usr/bin/pkexec` and one entry point of the
//!   helper, nothing else; see that section below.
//! - **Flatpak as the user** (`net` builds only, [`Exec::flatpak`]): the
//!   store's reads, installs, removals and Flathub addition and the
//!   automatic updates' reads and update; an install and an update run
//!   under `systemd-inhibit`; each argv one of `flatpak_argv`'s shapes, held to
//!   it again here, and waited for within that shape's limits, in a process
//!   group of its own that a deadline or a cap kills whole.
//! - **Settings on its Sources page** ([`Exec::open_settings_sources`],
//!   `process_settings.rs`): `/usr/bin/hyprnux-settings --page
//!   store-sources` as the person, from the store's Sources screen; one
//!   at a time, in a session of its own, its output to `/dev/null`, never
//!   waited for by the window (a thread reaps it). No elevation, no network.
//! - **An installed app, opened** ([`Exec::launch`], `process_launch.rs`):
//!   from a [`LaunchTarget`] (a launcher file of `/usr/share/applications`
//!   or a Flatpak app and its installation), by the person's own service
//!   manager: `/usr/bin/systemd-run --user --collect --quiet
//!   --service-type=exec --property=ExitType=cgroup
//!   --slice=app-graphical.slice -- /usr/bin/gio launch <file>` or
//!   `-- /usr/bin/flatpak run --user|--system <ref>`. The argv is read
//!   back and held to those shapes again here, the launcher file must be an
//!   ordinary file, and the environment is `PATH`, `LC_ALL=C`,
//!   `XDG_RUNTIME_DIR` and `DBUS_SESSION_BUS_ADDRESS` only; waited for
//!   within a short bound, output capped. No fallback, no elevation, no
//!   network; `Program::SystemdRun`'s other uses (the root helper's units)
//!   are unchanged and cannot take this argv.
//!
//! Test builds also start their private bus daemon here
//! (`start_test_dbus_daemon`): it runs until dropped, unlike a call.
//!
//! The rules every run keeps:
//!
//! - **A closed set of programs.** [`Program`] names each one by an absolute
//!   path; there is no `PATH` lookup and no shell. A [`Call`] may only name a
//!   program that reads ([`Program::is_local_read`]): pacman itself is
//!   started only as a [`Query`] or a [`Mutation`].
//! - **No argument from data.** A [`Call`]'s arguments are `&'static str`
//!   literals; a [`Query`]'s or a [`Mutation`]'s argv comes from a builder,
//!   and its constructor checks it again against its stage's allow-list (a
//!   mutation's for the helper's own transaction).
//! - **A cleared environment.** Only `LC_ALL=C` and `PATH=/usr/bin` (and,
//!   for a Flatpak run as the user, the person's `HOME` and `XDG_DATA_HOME`
//!   when given, [`FlatpakEnv`]: never a `FLATPAK_*`, bus, display or
//!   session variable; for Settings, the session's own variables of a fixed
//!   list instead of `LC_ALL=C`, `process_settings.rs`; for the opening of an
//!   app, `XDG_RUNTIME_DIR` and `DBUS_SESSION_BUS_ADDRESS` besides, `process_launch.rs`);
//!   the working directory is `/`; stdin is closed, or, for a mutation that asks
//!   for it, a pipe the caller holds, or `gpgv`'s data. No other descriptor
//!   reaches a child but `gpgv`'s signature at descriptor 3: the store
//!   opens every descriptor close-on-exec.
//! - **Bounded.** A call and a query have a timeout, a cap on stdout (past
//!   it the child is killed and the output dropped) and a cap on stderr
//!   (past it the text is cut and marked). A mutation is never killed on a timer: it runs
//!   until it ends or the caller interrupts it with `SIGINT`
//!   ([`RunningMutation::interrupt`]); what it prints reaches the caller as
//!   read, and its relay to the app is cut at [`RELAY_LINE_MAX`] per line and
//!   stops at [`RELAY_TOTAL_MAX`] ([`Relay`]). Every child is reaped.
//! - **Signals as a program started from a shell gets them.** Each child
//!   unblocks every signal before `exec`, whatever the starting thread
//!   blocks (the root helper blocks its cancelling signals), and gets
//!   `SIGINT`, `SIGQUIT`, `SIGHUP` and `SIGTERM` back to their default
//!   action, whatever the store was started with (`exec` keeps an ignored
//!   signal ignored): `SIGINT` reaches pkexec and pacman, and ends them.
//! - **Ended with the root helper where it must be.** The AUR build's
//!   containers and pasta get `SIGTERM` when the helper's thread that
//!   started them ends, and do not start once it is gone ([`ParentDeath`]),
//!   and the base commit's pacman `SIGKILL`, checked by its thread's pidfd
//!   ([`ThreadDeath`]); the commit unit never does, as it is past its point
//!   of no return.
//! - **One elevation.** Only [`start_helper`] runs `pkexec`, with the argv
//!   of [`RUNNER_FAMILIES`]' entry points alone, and never in a test build
//!   or a build whose helper is not turned on. Nothing runs `sudo`.
//! - **A seam that cannot apply refuses.** [`Exec::Refuse`], a
//!   [`FixtureExec`] with no answer for a call or a query, and a stand-in that is
//!   missing or is the real program give [`ExecError::Refused`]; they never
//!   run the real program. [`Exec::real`] panics in a test build.
//!
//! **How the real runner waits.** One thread, no sleep and no `try_wait`
//! loop: it takes a pidfd right after the spawn (the child is not reaped yet,
//! so the PID cannot have been reused), sets the pipes non-blocking and
//! `poll`s the pidfd and both pipes against the time left to the deadline.
//! Once the child has exited it keeps reading the pipes to EOF within the same
//! deadline, so a grandchild holding a pipe open cannot hang the call. A
//! deadline or a cap ends in `pidfd_send_signal(SIGKILL)` (and, for a run in
//! a group of its own, `SIGKILL` to the group first) then `wait`. A
//! mutation `poll`s the same way, with the caller's own descriptors (its
//! client, its signals) in the same set and no deadline unless the caller
//! gives one; reaching it only returns.

use std::collections::VecDeque;
use std::ffi::{OsStr, OsString};
use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd, RawFd};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::time::{Duration, Instant};

use rustix::event::{poll, PollFd, PollFlags, Timespec};
use rustix::fs::{fcntl_setfl, OFlags, SeekFrom};
use rustix::io::Errno;
use rustix::process::{
    kill_process, kill_process_group, pidfd_open, pidfd_send_signal, Pid, PidfdFlags, Signal,
};

// By their full paths: the root helper's entry points compile this module
// with the same paths.
use crate::backend::pacman::argv::{check_argv, check_argv_for, Argv, GuardError, Stage};
use crate::elevation::{entry_point, Launch, PKEXEC};
use crate::helper::aur::protocol::{MAX_NODES, RECIPE_NODE_MAX_BYTES};
use crate::helper::unit::{check_unit_argv, CommitUnit};
use crate::helper::Family;
use crate::ident::TransactionId;

// The AUR build's root programs, in a file of their own.
#[path = "process_aur.rs"]
mod aur;
pub use aur::BaseMounts;

// Settings' Sources page, opened as the user, in a file of its own.
#[path = "process_settings.rs"]
mod settings;
// The helper binaries share this file and use none of them.
#[allow(unused_imports)]
pub use settings::{SettingsOpenError, SETTINGS_SOURCES_ARGS};

// An installed app opened in the person's session, in a file of its own.
#[path = "process_launch.rs"]
mod launch;
// The helper binaries share this file and use none of them.
#[allow(unused_imports)]
pub use launch::{LaunchError, LaunchTarget};

// The local build of an AUR recipe, as the user, in a file of its own.
#[path = "process_makepkg.rs"]
mod makepkg;
// The helper binaries share this file and use none of them.
#[allow(unused_imports)]
pub use makepkg::{MakepkgEnd, MakepkgOutput, MakepkgRefused, MakepkgRun, PACKAGE_EXTENSION};

#[cfg(any(test, debug_assertions))]
use std::sync::atomic::{AtomicUsize, Ordering};
#[cfg(any(test, debug_assertions))]
use std::sync::{Arc, Mutex, PoisonError};

/// A program the store may start: a closed set of absolute paths.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Program {
    /// Ships with pacman: with no argument it dumps the configuration, the
    /// repositories in `pacman.conf`'s order with their usage.
    PacmanConf,
    /// pacman itself: only ever a [`Query`] as the user or a [`Mutation`]
    /// of the root helper.
    Pacman,
    /// The transient commit unit's two programs (design section 10): started
    /// by the root helper only, through their own typed builder.
    SystemdRun,
    /// The commit unit's inhibitor, and the Flatpak runs' (around
    /// [`Program::Flatpak`]'s install and update alone).
    SystemdInhibit,
    /// Flatpak as the user: only ever one of `flatpak_argv`'s runs
    /// ([`Exec::flatpak`]). `net` builds only.
    #[cfg(feature = "net")]
    Flatpak,
    /// GnuPG's signature checker: only ever [`GPGV_VERIFY`], with its two
    /// inputs ([`Exec::run_with_input`]).
    Gpgv,
    /// The group database's entry of `wheel` (`getgrnam` through NSS),
    /// and the account's name: after a refused password they pick the text
    /// shown, nothing else (`planner::pacman_runner::admin`).
    Getent,
    Whoami,
    /// The AUR build's (`process_aur`): `nft` in a build's namespace,
    /// pasta, its link, and `unshare`, the maker of the namespace and of
    /// the user namespace that owns it. Never a call: each has its own
    /// typed entry point.
    Nft,
    Pasta,
    Unshare,
    /// The AUR build's too: only ever `stop` and `is-active` on one of the
    /// build's own scopes ([`Exec::stop_scope`], [`Exec::scope_state`]).
    Systemctl,
    /// The local build of an AUR recipe, as the user: only ever
    /// [`Exec::makepkg`], with its fixed argv, never a call.
    Makepkg,
    /// The keyring repair's root programs (`docs/privileged-helper.md`
    /// section 7, step 4b): only ever one of [`ROOT_CALLS`], through
    /// [`Exec::run_root`]. `pacman-key` only as the one `--populate`
    /// argv of [`PACMAN_KEY_ARGVS`]; `gpg` only to list a key file in a
    /// throwaway folder; the check script of `hyprnux-keyring` only as
    /// shipped.
    PacmanKey,
    Gpg,
    KeyringCheck,
    /// Settings, as the user, on its Sources page: only ever
    /// [`Exec::open_settings_sources`], with the fixed argv
    /// [`SETTINGS_SOURCES_ARGS`], detached; never a call.
    HyprnuxSettings,
    /// An installed app's launcher: only ever `gio launch <file>` under the
    /// person's own service manager ([`Exec::launch`]), never a call.
    Gio,
    /// The next four exist to test the real runner, and are none of them a
    /// package manager or a network client.
    #[cfg(test)]
    TestEnv,
    #[cfg(test)]
    TestSleep,
    #[cfg(test)]
    TestYes,
    /// With `of=/dev/stderr`, writes to stderr without end.
    #[cfg(test)]
    TestDd,
    #[cfg(test)]
    TestMissing,
    /// The private D-Bus daemon of the bus tests, started by
    /// [`start_test_dbus_daemon`] only, never by [`Exec`].
    #[cfg(test)]
    TestDbusDaemon,
}

impl Program {
    pub const fn path(self) -> &'static str {
        match self {
            Self::PacmanConf => "/usr/bin/pacman-conf",
            Self::Pacman => "/usr/bin/pacman",
            Self::SystemdRun => "/usr/bin/systemd-run",
            Self::SystemdInhibit => "/usr/bin/systemd-inhibit",
            #[cfg(feature = "net")]
            Self::Flatpak => "/usr/bin/flatpak",
            Self::Gpgv => "/usr/bin/gpgv",
            Self::Getent => "/usr/bin/getent",
            Self::Whoami => "/usr/bin/whoami",
            Self::Nft => "/usr/bin/nft",
            Self::Pasta => "/usr/bin/pasta",
            Self::Unshare => "/usr/bin/unshare",
            Self::Systemctl => "/usr/bin/systemctl",
            Self::Makepkg => "/usr/bin/makepkg",
            Self::PacmanKey => "/usr/bin/pacman-key",
            Self::Gpg => "/usr/bin/gpg",
            Self::KeyringCheck => "/usr/share/libalpm/scripts/hyprnux-keyring-check",
            Self::HyprnuxSettings => "/usr/bin/hyprnux-settings",
            Self::Gio => "/usr/bin/gio",
            #[cfg(test)]
            Self::TestEnv => "/usr/bin/env",
            #[cfg(test)]
            Self::TestSleep => "/usr/bin/sleep",
            #[cfg(test)]
            Self::TestYes => "/usr/bin/yes",
            #[cfg(test)]
            Self::TestDd => "/usr/bin/dd",
            #[cfg(test)]
            Self::TestMissing => "/nonexistent/hyprnux-store-test-program",
            #[cfg(test)]
            Self::TestDbusDaemon => "/usr/bin/dbus-daemon",
        }
    }

    /// Whether a [`Call`] may name it: a program that only reads. pacman,
    /// the commit unit's programs and Flatpak are not: they run as a
    /// [`Query`], a [`Mutation`] or a checked Flatpak run, or not at all.
    /// Every program is named, so a new one must be classified here.
    pub const fn is_local_read(self) -> bool {
        match self {
            Self::Pacman
            | Self::SystemdRun
            | Self::SystemdInhibit
            | Self::Nft
            | Self::Pasta
            | Self::Unshare
            | Self::Systemctl
            | Self::Makepkg
            | Self::PacmanKey
            | Self::Gpg
            | Self::KeyringCheck
            | Self::HyprnuxSettings
            | Self::Gio => false,
            #[cfg(feature = "net")]
            Self::Flatpak => false,
            Self::PacmanConf | Self::Gpgv | Self::Getent | Self::Whoami => true,
            #[cfg(test)]
            Self::TestEnv
            | Self::TestSleep
            | Self::TestYes
            | Self::TestDd
            | Self::TestMissing
            | Self::TestDbusDaemon => true,
        }
    }

    /// Whether its call takes the two inputs of [`CallInput`]: then
    /// [`Exec::run_with_input`] runs it, never [`Exec::run`].
    pub const fn takes_input(self) -> bool {
        matches!(self, Self::Gpgv)
    }
}

/// The one `gpgv` call: a detached signature (descriptor 3) checked
/// against the data on stdin, with pacman's public keyring only. Its two
/// users, both through `backend::pacman::sigcheck`: the AppStream package
/// and each database the private copy's refresh takes. `--homedir
/// /var/empty` so no user's GnuPG files are read; `--status-fd 1` so the
/// verdict is the machine-readable status lines on stdout. gpgv asks
/// nothing and refuses `--batch`.
pub const GPGV_VERIFY: Call = Call {
    program: Program::Gpgv,
    args: &[
        "--homedir",
        "/var/empty",
        "--status-fd",
        "1",
        "--keyring",
        "/etc/pacman.d/gnupg/pubring.gpg",
        "--",
        "/dev/fd/3",
        "-",
    ],
    class: CallClass::LocalRead,
    limits: Limits {
        timeout: Duration::from_secs(60),
        stdout_max: 64 * 1024,
        stderr_max: 16 * 1024,
    },
};

/// One part of a [`RootCall`]'s argv: a literal, or the transaction's own
/// throwaway GnuPG folder ([`GpgHome`]), the one part that is not written
/// here. Nothing read from a file, pacman or gpg is ever a part.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RootArg {
    Fixed(&'static str),
    GpgHome,
}

/// The bounds of a [`RootCall`]: a total deadline, a deadline on silence
/// (no byte on either stream) for the populate, and caps on both streams
/// that refuse the run, never cut it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RootLimits {
    pub total: Duration,
    pub inactivity: Option<Duration>,
    pub stdout_max: usize,
    pub stderr_max: usize,
}

/// One of the keyring repair's root runs (`docs/privileged-helper.md`
/// section 7, step 4b): a fixed program and literal arguments, made in this
/// module only ([`ROOT_CALLS`]). Run by [`Exec::run_root`], which refuses
/// any other.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RootCall {
    program: Program,
    args: &'static [RootArg],
    limits: RootLimits,
}

/// The throwaway GnuPG folder of one transaction's run:
/// `/run/hyprnux-store/<id>/<leaf>`, made empty, root 0700, by the run
/// folder's descriptor before the call (`RunDir::make_gpg_home`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GpgHome(String);

/// Which run's [`GpgHome`]: the helper's, before the offer, or the commit
/// runner's, when it checks everything again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GpgHomeLeaf {
    Helper,
    Runner,
}

impl GpgHomeLeaf {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Helper => "gpg-helper",
            Self::Runner => "gpg-runner",
        }
    }
}

impl GpgHome {
    pub fn of(id: &TransactionId, leaf: GpgHomeLeaf) -> Self {
        Self(format!(
            "{}/{}/{id}/{}",
            crate::helper::run_dir::RUN,
            crate::helper::run_dir::STORE_DIR,
            leaf.name()
        ))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The 30 s bound of the repair's reads.
const KEYRING_READ_LIMITS: RootLimits = RootLimits {
    total: Duration::from_secs(30),
    inactivity: None,
    stdout_max: 64 * 1024,
    stderr_max: 64 * 1024,
};

/// pacman's own check of the two key packages' files against their
/// package's file list (`-Qkk`: type, owner, mode, size, time, checksum).
pub const KEYRING_FILES_CHECK: RootCall = RootCall {
    program: Program::Pacman,
    args: &[
        RootArg::Fixed("-Qkk"),
        RootArg::Fixed("--"),
        RootArg::Fixed("archlinux-keyring"),
        RootArg::Fixed("hyprnux-keyring"),
    ],
    limits: KEYRING_READ_LIMITS,
};

/// The listing of a shipped key file: which fingerprints are primary keys.
/// In the throwaway folder, never pacman's keyring.
const GPG_SHOW_LIMITS: RootLimits = RootLimits {
    total: Duration::from_secs(30),
    inactivity: None,
    // Arch's file lists about 120 KB.
    stdout_max: 1024 * 1024,
    stderr_max: 64 * 1024,
};

pub const GPG_SHOW_ARCHLINUX: RootCall = RootCall {
    program: Program::Gpg,
    args: &[
        RootArg::Fixed("--homedir"),
        RootArg::GpgHome,
        RootArg::Fixed("--batch"),
        RootArg::Fixed("--no-autostart"),
        RootArg::Fixed("--no-options"),
        RootArg::Fixed("--with-colons"),
        RootArg::Fixed("--show-keys"),
        RootArg::Fixed("--"),
        RootArg::Fixed("/usr/share/pacman/keyrings/archlinux.gpg"),
    ],
    limits: GPG_SHOW_LIMITS,
};

pub const GPG_SHOW_HYPRNUX: RootCall = RootCall {
    program: Program::Gpg,
    args: &[
        RootArg::Fixed("--homedir"),
        RootArg::GpgHome,
        RootArg::Fixed("--batch"),
        RootArg::Fixed("--no-autostart"),
        RootArg::Fixed("--no-options"),
        RootArg::Fixed("--with-colons"),
        RootArg::Fixed("--show-keys"),
        RootArg::Fixed("--"),
        RootArg::Fixed("/usr/share/pacman/keyrings/hyprnux.gpg"),
    ],
    limits: GPG_SHOW_LIMITS,
};

/// The populate's bounds: 120 s without a byte, 5 minutes in all.
pub const POPULATE_LIMITS: RootLimits = RootLimits {
    total: Duration::from_secs(5 * 60),
    inactivity: Some(Duration::from_secs(120)),
    stdout_max: 1024 * 1024,
    stderr_max: 1024 * 1024,
};

/// The populate of both key packages, what their own install scripts run:
/// the only `pacman-key` argv anywhere in the helper. The repair needs
/// `hyprnux-keyring` (its check script), so Arch's alone is never run.
pub const POPULATE_ARCHLINUX_HYPRNUX: RootCall = RootCall {
    program: Program::PacmanKey,
    args: &[
        RootArg::Fixed("--populate"),
        RootArg::Fixed("archlinux"),
        RootArg::Fixed("hyprnux"),
    ],
    limits: POPULATE_LIMITS,
};

/// The check `hyprnux-keyring` ships, of pacman's keyring after a populate:
/// every trusted key valid and enabled, every revoked one disabled or
/// absent. Good: exit 0 and nothing on stdout.
pub const KEYRING_CHECK_ARCHLINUX: RootCall = RootCall {
    program: Program::KeyringCheck,
    args: &[
        RootArg::Fixed("/etc/pacman.d/gnupg"),
        RootArg::Fixed("/usr/share/pacman/keyrings"),
        RootArg::Fixed("archlinux"),
    ],
    limits: KEYRING_READ_LIMITS,
};

pub const KEYRING_CHECK_HYPRNUX: RootCall = RootCall {
    program: Program::KeyringCheck,
    args: &[
        RootArg::Fixed("/etc/pacman.d/gnupg"),
        RootArg::Fixed("/usr/share/pacman/keyrings"),
        RootArg::Fixed("hyprnux"),
    ],
    limits: KEYRING_READ_LIMITS,
};

/// Every root call: [`Exec::run_root`] runs these and nothing else.
pub const ROOT_CALLS: [RootCall; 6] = [
    KEYRING_FILES_CHECK,
    GPG_SHOW_ARCHLINUX,
    GPG_SHOW_HYPRNUX,
    POPULATE_ARCHLINUX_HYPRNUX,
    KEYRING_CHECK_ARCHLINUX,
    KEYRING_CHECK_HYPRNUX,
];

/// The only `pacman-key` argv the store ever runs, program first. Never
/// `--init`, `--recv-keys`, `--refresh-keys`, `--lsign-key`, `--edit-key`,
/// `--import`, `--import-trustdb`, `--keyserver` or `--updatedb`, and never
/// a key id, a fingerprint or a version.
pub const PACMAN_KEY_ARGVS: [&[&str]; 1] =
    [&["/usr/bin/pacman-key", "--populate", "archlinux", "hyprnux"]];

impl RootCall {
    /// Whether its argv names the throwaway GnuPG folder.
    pub fn needs_home(&self) -> bool {
        self.args.contains(&RootArg::GpgHome)
    }

    /// The argv, program first, `home` in the [`RootArg::GpgHome`] part.
    /// Refused: a home missing for a call that names one, or given to one
    /// that does not.
    pub fn argv(&self, home: Option<&GpgHome>) -> Result<Vec<String>, ExecError> {
        if self.needs_home() != home.is_some() {
            return Err(ExecError::Refused(format!(
                "{}: a GnuPG folder where the call names none, or none where it names one",
                self.program.path()
            )));
        }
        let mut argv = vec![self.program.path().to_string()];
        for arg in self.args {
            argv.push(match (arg, home) {
                (RootArg::Fixed(text), _) => (*text).to_string(),
                (RootArg::GpgHome, Some(home)) => home.as_str().to_string(),
                (RootArg::GpgHome, None) => unreachable!("checked above"),
            });
        }
        Ok(argv)
    }
}

/// The rule every root call's argv is held to before it starts: one of
/// [`ROOT_CALLS`], and a `pacman-key` argv one of [`PACMAN_KEY_ARGVS`]
/// exactly.
pub fn check_root_argv(call: &RootCall, argv: &[String]) -> Result<(), ExecError> {
    let refuse = |why: &str| Err(ExecError::Refused(format!("{}: {why}", argv.join(" "))));
    if !ROOT_CALLS.contains(call) {
        return refuse("not one of the store's root calls");
    }
    if argv.first().map(String::as_str) != Some(call.program.path()) {
        return refuse("not its program");
    }
    if call.program == Program::PacmanKey
        && !PACMAN_KEY_ARGVS
            .iter()
            .any(|allowed| allowed.iter().eq(argv.iter()))
    {
        return refuse("not the populate");
    }
    Ok(())
}

/// The descriptor a [`CallInput`]'s `fd3` is at in the child, as
/// [`GPGV_VERIFY`] names it (`/dev/fd/3`).
const INPUT_FD: RawFd = 3;

/// The two inputs of a call that takes them ([`Program::takes_input`]):
/// stdin, and a second file at descriptor 3. Each is read from its start.
#[derive(Debug)]
pub struct CallInput {
    pub stdin: OwnedFd,
    pub fd3: OwnedFd,
}

/// What a call may touch. Only local reads exist so far; a network read and
/// a mutation come with the calls that need them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallClass {
    LocalRead,
}

/// The bounds of one call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub timeout: Duration,
    pub stdout_max: usize,
    pub stderr_max: usize,
}

/// One fixed invocation: every argument is a `&'static str` literal, so no
/// argument can be built from catalog data or a name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Call {
    pub program: Program,
    pub args: &'static [&'static str],
    pub class: CallClass,
    pub limits: Limits,
}

impl Call {
    /// The call as a line, for a refusal's text and the logs: never run.
    fn line(&self) -> String {
        let mut line = self.program.path().to_string();
        for arg in self.args {
            line.push(' ');
            line.push_str(arg);
        }
        line
    }
}

/// How a process ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitKind {
    Code(i32),
    Signal(i32),
}

impl ExitKind {
    pub fn is_success(self) -> bool {
        self == Self::Code(0)
    }
}

/// What a finished call printed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Output {
    pub status: ExitKind,
    pub stdout: Vec<u8>,
    /// At most `stderr_max` bytes.
    pub stderr: Vec<u8>,
    /// More was printed than `stderr` holds.
    pub stderr_truncated: bool,
}

/// Why a call gave no output.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ExecError {
    /// Not there, or not a regular executable file.
    #[error("{} is missing", .0.path())]
    Missing(Program),
    #[error("could not start the program: {0}")]
    Spawn(SpawnError),
    /// Killed at the deadline and reaped.
    #[error("{} did not finish in time", .0.path())]
    TimedOut(Program),
    /// Past its stdout cap: killed, reaped, the output dropped.
    #[error("{} printed more than the store reads", .0.path())]
    StdoutTooLarge(Program),
    /// A root call's stderr past its cap ([`RootLimits`]): killed, reaped,
    /// the output dropped.
    #[error("{} printed more on stderr than the store reads", .0.path())]
    StderrTooLarge(Program),
    #[error("could not talk to the program: {0}")]
    Io(io::ErrorKind),
    /// The seam did not run it: [`Exec::Refuse`], or a fixture with no
    /// answer for this call.
    #[error("not run: {0}")]
    Refused(String),
}

/// Why a program did not start: the error's kind, and the system's own
/// error number when there was one. A hook's error before `exec` reaches
/// the parent as that number alone, and many numbers (`ESRCH`, `ENODEV`)
/// have no kind of their own: the number is what the log needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpawnError {
    pub kind: io::ErrorKind,
    pub errno: Option<i32>,
}

impl SpawnError {
    /// The system's error number `errno`.
    pub fn os(errno: i32) -> Self {
        Self::from(&io::Error::from_raw_os_error(errno))
    }
}

impl From<&io::Error> for SpawnError {
    fn from(why: &io::Error) -> Self {
        Self {
            kind: why.kind(),
            errno: why.raw_os_error(),
        }
    }
}

impl From<io::Error> for SpawnError {
    fn from(why: io::Error) -> Self {
        Self::from(&why)
    }
}

impl From<Errno> for SpawnError {
    fn from(errno: Errno) -> Self {
        Self::os(errno.raw_os_error())
    }
}

impl std::fmt::Display for SpawnError {
    /// `<kind> (errno <n>, <NAME>)`, the name left out for a number the
    /// table does not know, and the parenthesis for an error with no number.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.kind)?;
        match self.errno {
            None => Ok(()),
            Some(errno) => match errno_name(errno) {
                Some(name) => write!(f, " (errno {errno}, {name})"),
                None => write!(f, " (errno {errno})"),
            },
        }
    }
}

/// The name of the system's error number `errno`: the ones a start can
/// meet (the `fork`, the hooks, the `exec`).
fn errno_name(errno: i32) -> Option<&'static str> {
    macro_rules! names {
        ($($name:ident),* $(,)?) => {
            match errno {
                $(libc::$name => Some(stringify!($name)),)*
                _ => None,
            }
        };
    }
    names!(
        EPERM,
        ENOENT,
        ESRCH,
        EINTR,
        EIO,
        ENXIO,
        E2BIG,
        ENOEXEC,
        EBADF,
        ECHILD,
        EAGAIN,
        ENOMEM,
        EACCES,
        EFAULT,
        EBUSY,
        EEXIST,
        EXDEV,
        ENODEV,
        ENOTDIR,
        EISDIR,
        EINVAL,
        ENFILE,
        EMFILE,
        ETXTBSY,
        EFBIG,
        ENOSPC,
        EROFS,
        EMLINK,
        EPIPE,
        ENAMETOOLONG,
        ENOSYS,
        ELOOP,
        EOVERFLOW,
        ELIBBAD,
        EOPNOTSUPP,
        EUSERS,
    )
}

/// Which seam an [`Exec`] is, for the pairing rule with a [`SystemRoot`](crate::backend::SystemRoot).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecKind {
    Real,
    // Only a fixture runner has it, and release builds have none.
    #[cfg_attr(not(any(test, debug_assertions)), expect(dead_code))]
    Fixture,
    // The same for the stand-in runner.
    #[cfg_attr(not(any(test, debug_assertions)), expect(dead_code))]
    StandIn,
    Refuse,
}

/// The real runner. Only [`Exec::real`] makes one.
#[derive(Debug)]
pub struct RealExec {
    /// What a Flatpak run is given of the person's folders
    /// ([`Exec::with_flatpak_env`]); nothing by default.
    #[cfg(feature = "net")]
    flatpak_env: FlatpakEnv,
    /// Private: no other code builds one.
    _only_real: (),
}

/// The person's folders a Flatpak run as the user is given, its
/// environment being otherwise the runner's own: Flatpak finds the user
/// installation under `$XDG_DATA_HOME/flatpak`, else
/// `$HOME/.local/share/flatpak`. `None` gives the run no such variable, and
/// so does a path that is not [`usable`](FlatpakEnv::sanitized).
#[cfg(feature = "net")]
#[derive(Debug, Clone, Default)]
pub struct FlatpakEnv {
    pub home: Option<PathBuf>,
    pub xdg_data_home: Option<PathBuf>,
}

/// The longest folder a Flatpak run is given, in bytes (`PATH_MAX`).
#[cfg(feature = "net")]
const FLATPAK_ENV_PATH_MAX: usize = 4096;

#[cfg(feature = "net")]
impl FlatpakEnv {
    /// Only the folders a run may be given: absolute, with no `..`, no
    /// NUL, and at most [`FLATPAK_ENV_PATH_MAX`] bytes. Any other is
    /// dropped, never repaired.
    pub fn sanitized(self) -> Self {
        fn usable(path: PathBuf) -> Option<PathBuf> {
            use std::os::unix::ffi::OsStrExt;
            let bytes = path.as_os_str().as_bytes();
            let plain = path.is_absolute()
                && bytes.len() <= FLATPAK_ENV_PATH_MAX
                && !bytes.contains(&0)
                && !path
                    .components()
                    .any(|part| matches!(part, std::path::Component::ParentDir));
            plain.then_some(path)
        }
        Self {
            home: self.home.and_then(usable),
            xdg_data_home: self.xdg_data_home.and_then(usable),
        }
    }

    /// The variables of a run: `HOME` and `XDG_DATA_HOME`, those that are
    /// set and [`sanitized`](Self::sanitized), and no other.
    fn variables(self) -> Vec<(&'static str, PathBuf)> {
        let clean = self.sanitized();
        [("HOME", clean.home), ("XDG_DATA_HOME", clean.xdg_data_home)]
            .into_iter()
            .filter_map(|(name, path)| Some((name, path?)))
            .collect()
    }
}

/// Runs a [`Call`].
#[derive(Debug)]
pub enum Exec {
    Real(RealExec),
    /// Answers from data: debug and test builds only, so a packaged store
    /// cannot be pointed at one.
    #[cfg(any(test, debug_assertions))]
    #[cfg_attr(not(test), expect(dead_code))] // tests only until a debug QA mode
    Fixture(Arc<FixtureExec>),
    /// Runs each program's stand-in under a sandbox root instead of the
    /// program: debug and test builds only, for the root helper under
    /// `tests/fixtures/fake-pkexec`. See [`StandInExec`].
    #[cfg(any(test, debug_assertions))]
    StandIn(StandInExec),
    /// Runs nothing, whatever the call: tests, and the automatic updates
    /// of a debug build (`--auto-update`, `net` builds).
    #[cfg_attr(not(any(test, feature = "net")), expect(dead_code))]
    Refuse,
}

impl Exec {
    /// The real runner. A test that asks for it fails here, before it can
    /// start anything: tests use a [`FixtureExec`] or [`Refuse`](Self::Refuse).
    pub fn real() -> Self {
        if cfg!(test) {
            panic!("a test asked for the real process runner; tests use a fixture Exec");
        }
        Self::Real(RealExec {
            #[cfg(feature = "net")]
            flatpak_env: FlatpakEnv::default(),
            _only_real: (),
        })
    }

    /// This runner, its Flatpak runs given `env` ([`FlatpakEnv`]): the real
    /// and the stand-in runners keep it, a fixture ignores it.
    #[cfg(feature = "net")]
    pub fn with_flatpak_env(self, env: FlatpakEnv) -> Self {
        let flatpak_env = env.sanitized();
        match self {
            Self::Real(real) => Self::Real(RealExec {
                flatpak_env,
                ..real
            }),
            #[cfg(any(test, debug_assertions))]
            Self::StandIn(stand_in) => Self::StandIn(StandInExec {
                flatpak_env,
                ..stand_in
            }),
            #[cfg(any(test, debug_assertions))]
            Self::Fixture(_) => self,
            Self::Refuse => self,
        }
    }

    /// The stand-in runner under `base` ([`StandInExec`]). Debug and test
    /// builds only.
    #[cfg(any(test, debug_assertions))]
    pub fn stand_in(base: &Path) -> Self {
        Self::StandIn(StandInExec {
            base: base.to_owned(),
            main_thread_only: false,
            #[cfg(test)]
            base_commit_fails: None,
            #[cfg(feature = "net")]
            flatpak_env: FlatpakEnv::default(),
        })
    }

    /// [`stand_in`](Self::stand_in) whose base commit does not start, as
    /// if its start had failed with `errno`: for the test of what B4 makes
    /// of that end, which no stand-in can cause.
    #[cfg(test)]
    pub fn stand_in_failing_base_commit(base: &Path, errno: i32) -> Self {
        Self::StandIn(StandInExec {
            base: base.to_owned(),
            main_thread_only: false,
            base_commit_fails: Some(errno),
            #[cfg(feature = "net")]
            flatpak_env: FlatpakEnv::default(),
        })
    }

    /// [`stand_in`](Self::stand_in) held, as the real runner is, to start a
    /// container or pasta from the main thread only: for the test of that
    /// rule, which never reaches a real program this way.
    #[cfg(test)]
    pub fn stand_in_main_thread_only(base: &Path) -> Self {
        Self::StandIn(StandInExec {
            base: base.to_owned(),
            main_thread_only: true,
            base_commit_fails: None,
            #[cfg(feature = "net")]
            flatpak_env: FlatpakEnv::default(),
        })
    }

    pub fn kind(&self) -> ExecKind {
        match self {
            Self::Real(_) => ExecKind::Real,
            #[cfg(any(test, debug_assertions))]
            Self::Fixture(_) => ExecKind::Fixture,
            #[cfg(any(test, debug_assertions))]
            Self::StandIn(_) => ExecKind::StandIn,
            Self::Refuse => ExecKind::Refuse,
        }
    }

    /// Whether `program` can be started here, for detection: it reads the
    /// file system or a fixture's declared answers and starts nothing. A real
    /// runner needs a regular executable file at the program's path; a
    /// fixture says it is missing only when it was given
    /// [`ExecError::Missing`] for it; a refusing runner never starts
    /// anything, so it has nothing to be missing.
    pub fn has_program(&self, program: Program) -> bool {
        match self {
            Self::Real(_) => std::fs::metadata(program.path())
                .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0),
            #[cfg(any(test, debug_assertions))]
            Self::Fixture(fixture) => !fixture.declares_missing(program),
            #[cfg(any(test, debug_assertions))]
            Self::StandIn(stand_in) => stand_in.checked(program).is_ok(),
            Self::Refuse => true,
        }
    }

    /// Runs a local read. A call naming a program that is not one
    /// ([`Program::is_local_read`]) is refused by every runner, before
    /// anything else.
    pub fn run(&self, call: &Call) -> Result<Output, ExecError> {
        if !call.program.is_local_read() {
            return Err(ExecError::Refused(format!(
                "{} runs only as a checked root run, never as a call",
                call.program.path()
            )));
        }
        if call.program.takes_input() {
            return Err(ExecError::Refused(format!(
                "{} runs only with its inputs",
                call.program.path()
            )));
        }
        self.run_checked(call, None)
    }

    /// Runs a local read that takes two inputs ([`Program::takes_input`]):
    /// `input.stdin` as its stdin and `input.fd3` at descriptor 3, both
    /// from their start. Every other call is refused by every runner,
    /// before anything else. A fixture runner answers from its data and
    /// reads neither input.
    pub fn run_with_input(&self, call: &Call, input: CallInput) -> Result<Output, ExecError> {
        if !(call.program.is_local_read() && call.program.takes_input()) {
            return Err(ExecError::Refused(format!(
                "{} takes no input",
                call.program.path()
            )));
        }
        self.run_checked(call, Some(input))
    }

    fn run_checked(&self, call: &Call, input: Option<CallInput>) -> Result<Output, ExecError> {
        match self {
            Self::Real(_) => run_real(Path::new(call.program.path()), call, input, |_| {}),
            #[cfg(any(test, debug_assertions))]
            Self::Fixture(fixture) => fixture.run(call),
            #[cfg(any(test, debug_assertions))]
            Self::StandIn(stand_in) => {
                run_real(&stand_in.checked(call.program)?, call, input, |_| {})
            }
            Self::Refuse => Err(ExecError::Refused(format!(
                "this runner starts nothing ({})",
                call.line()
            ))),
        }
    }

    /// Runs a user query and waits for it within [`QUERY_LIMITS`], as
    /// [`run`](Self::run) waits for a call. A fixture runner answers only the
    /// exact argv it was given an answer for.
    pub fn query(&self, query: &Query) -> Result<Output, ExecError> {
        let args = query.argv.args();
        match self {
            Self::Real(_) => run_bounded(
                Path::new(Program::Pacman.path()),
                Program::Pacman,
                args,
                QUERY_LIMITS,
                None,
                false,
                |_| {},
            ),
            #[cfg(any(test, debug_assertions))]
            Self::Fixture(fixture) => fixture.query(query),
            #[cfg(any(test, debug_assertions))]
            Self::StandIn(stand_in) => run_bounded(
                &stand_in.checked(Program::Pacman)?,
                Program::Pacman,
                args,
                QUERY_LIMITS,
                None,
                false,
                |_| {},
            ),
            Self::Refuse => Err(ExecError::Refused(format!(
                "this runner starts nothing ({})",
                query.argv.display_for_reading()
            ))),
        }
    }

    /// Starts a root pacman run. Only the real runner and the stand-in
    /// runner start one; a fixture runner and the refusing one refuse. The
    /// AUR build's base commit is refused here: it starts only in its own
    /// namespaces ([`Exec::start_base_commit`]).
    pub fn start(&self, mutation: &Mutation) -> Result<RunningMutation, ExecError> {
        if mutation.stage == Stage::BaseCommit {
            return Err(ExecError::Refused(
                "the base commit starts only in its own namespaces".to_string(),
            ));
        }
        match self {
            Self::Real(_) => {
                RunningMutation::start(Path::new(Program::Pacman.path()), mutation, None)
            }
            #[cfg(any(test, debug_assertions))]
            Self::Fixture(_) => Err(ExecError::Refused(
                "a fixture runner starts no root run".to_string(),
            )),
            #[cfg(any(test, debug_assertions))]
            Self::StandIn(stand_in) => {
                RunningMutation::start(&stand_in.checked(Program::Pacman)?, mutation, None)
            }
            Self::Refuse => Err(ExecError::Refused(
                "this runner starts nothing (a root run)".to_string(),
            )),
        }
    }

    /// Runs one of the store's Flatpak runs as the user and waits
    /// for it within that run's limits, its argv held again to the run's
    /// exact shape (`flatpak_argv::check`): a runtime's ref, or anything
    /// else off the shapes, is refused by every runner before anything
    /// starts. A fixture runner answers only the exact argv it was given an
    /// answer for ([`FixtureExec::answering_query`]); the stand-in runner
    /// starts the stand-in of the run's program (for the update, the
    /// inhibitor's). Each run is a process group of its own, killed whole
    /// at its deadline or past its stdout cap: the update's `flatpak`, a
    /// child of `systemd-inhibit`, never outlives its inhibitor. A real or
    /// stand-in run gets the person's `HOME` and `XDG_DATA_HOME` when the
    /// runner was given them ([`Exec::with_flatpak_env`]), and no other
    /// variable but the two every child has; a fixture ignores them.
    #[cfg(feature = "net")]
    pub fn flatpak(&self, run: &crate::flatpak_argv::FlatpakArgv) -> Result<Output, ExecError> {
        let argv = run.argv();
        crate::flatpak_argv::check(&argv).map_err(|why| ExecError::Refused(why.to_string()))?;
        let (program, limits) = (run.program(), run.limits());
        match self {
            Self::Real(real) => run_bounded_env(
                Path::new(program.path()),
                program,
                &argv[1..],
                limits,
                None,
                true,
                &real.flatpak_env.clone().variables(),
                |_| {},
            ),
            #[cfg(any(test, debug_assertions))]
            Self::Fixture(fixture) => fixture.answer_argv(&argv, program, limits),
            #[cfg(any(test, debug_assertions))]
            Self::StandIn(stand_in) => run_bounded_env(
                &stand_in.checked(program)?,
                program,
                &argv[1..],
                limits,
                None,
                true,
                &stand_in.flatpak_env.clone().variables(),
                |_| {},
            ),
            Self::Refuse => Err(ExecError::Refused(format!(
                "this runner starts nothing ({})",
                argv.join(" ")
            ))),
        }
    }

    /// Starts the transient commit unit (`systemd-run`, design section 10)
    /// of `unit`'s transaction, its argv held again to the exact shape
    /// ([`check_unit_argv`]). It runs in a process group of its own and is
    /// never interrupted: it is past the point of no return, and dropping
    /// it only waits for it. Only the real runner and the stand-in runner
    /// start one; the stand-in runner checks `systemd-inhibit`'s stand-in
    /// too, which `fake-systemd-run` starts.
    pub fn start_unit(
        &self,
        unit: &CommitUnit,
        id: &TransactionId,
    ) -> Result<RunningMutation, ExecError> {
        check_unit_argv(&unit.argv(), id).map_err(|why| ExecError::Refused(why.to_string()))?;
        match self {
            Self::Real(_) => {
                RunningMutation::start_unit(Path::new(Program::SystemdRun.path()), unit)
            }
            #[cfg(any(test, debug_assertions))]
            Self::Fixture(_) => Err(ExecError::Refused(
                "a fixture runner starts no root run".to_string(),
            )),
            #[cfg(any(test, debug_assertions))]
            Self::StandIn(stand_in) => {
                stand_in.checked(Program::SystemdInhibit)?;
                RunningMutation::start_unit(&stand_in.checked(Program::SystemdRun)?, unit)
            }
            Self::Refuse => Err(ExecError::Refused(
                "this runner starts nothing (a commit unit)".to_string(),
            )),
        }
    }

    /// Runs one checker unit (`systemd-run --pipe`, section 9.7 of
    /// `docs/privileged-helper.md`) with `stdin` as its stdin, read from its
    /// start, and waits for it within `limits`:
    /// [`CHECKER_LIMITS`](crate::helper::aur::checker::CHECKER_LIMITS) for
    /// every run but a test's. Past their timeout the unit's client is
    /// killed and reaped, and nothing it printed is kept. Its argv is held
    /// again to the exact shape
    /// ([`check_checker_argv`](crate::helper::aur::checker::check_checker_argv)).
    /// Descriptor 3 is `/dev/null`: the unit gets only its stdin. Only the
    /// real runner and the stand-in runner start one.
    pub fn run_checker(
        &self,
        unit: &crate::helper::aur::checker::CheckerUnit,
        stdin: OwnedFd,
        limits: Limits,
    ) -> Result<Output, ExecError> {
        use crate::helper::aur::checker::check_checker_argv;
        check_checker_argv(unit).map_err(|why| ExecError::Refused(why.to_string()))?;
        let path = match self {
            Self::Real(_) => PathBuf::from(Program::SystemdRun.path()),
            #[cfg(any(test, debug_assertions))]
            Self::Fixture(_) => {
                return Err(ExecError::Refused(
                    "a fixture runner starts no checker".to_string(),
                ));
            }
            #[cfg(any(test, debug_assertions))]
            Self::StandIn(stand_in) => stand_in.checked(Program::SystemdRun)?,
            Self::Refuse => {
                return Err(ExecError::Refused(
                    "this runner starts nothing (a checker)".to_string(),
                ));
            }
        };
        let fd3 = std::fs::File::open("/dev/null")
            .map_err(|why| ExecError::Io(why.kind()))?
            .into();
        run_bounded(
            &path,
            Program::SystemdRun,
            unit.args(),
            limits,
            Some(CallInput { stdin, fd3 }),
            false,
            |_| {},
        )
    }
}

impl Exec {
    /// Runs one of the keyring repair's root calls ([`ROOT_CALLS`]) and
    /// waits for it within its [`RootLimits`], `inactivity` shortening its
    /// silence deadline (the commit runner's tuning; never lengthening
    /// it). Its argv is held to [`check_root_argv`] before anything starts,
    /// by every runner. It runs in a process group of its own, stdin
    /// `/dev/null`, the environment cleared but `LC_ALL=C` and
    /// `PATH=/usr/bin`; at a deadline the group gets `SIGTERM`, then
    /// `SIGKILL` after [`ROOT_TERM_GRACE`]. Past either cap it is killed
    /// and refused. Only the real runner and the stand-in runner start one.
    pub fn run_root(
        &self,
        call: &RootCall,
        home: Option<&GpgHome>,
        inactivity: Option<Duration>,
    ) -> Result<Output, ExecError> {
        let argv = call.argv(home)?;
        check_root_argv(call, &argv)?;
        let mut limits = call.limits;
        if let (Some(shipped), Some(asked)) = (limits.inactivity, inactivity) {
            limits.inactivity = Some(shipped.min(asked));
        }
        let path = match self {
            Self::Real(_) => PathBuf::from(call.program.path()),
            #[cfg(any(test, debug_assertions))]
            Self::Fixture(_) => {
                return Err(ExecError::Refused(
                    "a fixture runner starts no root run".to_string(),
                ));
            }
            #[cfg(any(test, debug_assertions))]
            Self::StandIn(stand_in) => stand_in.checked(call.program)?,
            Self::Refuse => {
                return Err(ExecError::Refused(format!(
                    "this runner starts nothing ({})",
                    argv.join(" ")
                )));
            }
        };
        run_root_bounded(&path, call.program, &argv[1..], limits)
    }
}

/// The runner of the root helper under `tests/fixtures/fake-pkexec`: each
/// program's stand-in is the file at the program's path under `base`
/// (`<base>/usr/bin/pacman` for `/usr/bin/pacman`), run with the same
/// arguments, environment and bounds. Debug and test builds only.
///
/// A stand-in that cannot apply refuses, and the real program is never run
/// in its place: the stand-in must be a regular executable file of its own,
/// not a link, neither setuid nor setgid, and neither the real program (the
/// same file, a hard link to it, or a copy of its bytes).
#[cfg(any(test, debug_assertions))]
#[derive(Debug)]
pub struct StandInExec {
    base: std::path::PathBuf,
    /// Held to `Exec::refuse_off_the_main_thread`, as the real runner is.
    main_thread_only: bool,
    /// The base commit's start fails with this error number, nothing
    /// started ([`Exec::stand_in_failing_base_commit`]).
    #[cfg(test)]
    base_commit_fails: Option<i32>,
    /// What a Flatpak run is given ([`Exec::with_flatpak_env`]).
    #[cfg(feature = "net")]
    flatpak_env: FlatpakEnv,
}

/// The largest real program a stand-in is compared with byte for byte.
#[cfg(any(test, debug_assertions))]
const STAND_IN_COMPARE_MAX: u64 = 64 * 1024 * 1024;

#[cfg(any(test, debug_assertions))]
impl StandInExec {
    /// The stand-in's path for `program`, once it passed the checks.
    fn checked(&self, program: Program) -> Result<std::path::PathBuf, ExecError> {
        use std::os::unix::fs::MetadataExt;
        let refuse = |why: &str| {
            Err(ExecError::Refused(format!(
                "the stand-in for {} {why}",
                program.path()
            )))
        };
        let real = Path::new(program.path());
        let path = self
            .base
            .join(real.strip_prefix("/").expect("a program path is absolute"));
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
        if let Ok(real_meta) = std::fs::metadata(real) {
            if (real_meta.dev(), real_meta.ino()) == (meta.dev(), meta.ino()) {
                return refuse("is the real program");
            }
            if real_meta.len() == meta.len() {
                if meta.len() > STAND_IN_COMPARE_MAX {
                    return refuse("cannot be compared with the real program");
                }
                match (std::fs::read(real), std::fs::read(&path)) {
                    (Ok(a), Ok(b)) if a != b => {}
                    (Ok(_), Ok(_)) => return refuse("is a copy of the real program"),
                    _ => return refuse("cannot be compared with the real program"),
                }
            }
        }
        Ok(path)
    }
}

/// What a [`FixtureExec`] answers to one call.
#[cfg(any(test, debug_assertions))]
#[derive(Debug, Clone)]
#[cfg_attr(not(test), expect(dead_code))] // see `Exec::Fixture`
pub enum FixtureAnswer {
    Output {
        status: ExitKind,
        stdout: Vec<u8>,
        stderr: Vec<u8>,
    },
    Error(ExecError),
}

/// What a test calls with each query's argv before it is answered, to look
/// at what is held while it runs.
#[cfg(test)]
#[derive(Default)]
struct OnQuery(Option<QueryLook>);

#[cfg(test)]
type QueryLook = Box<dyn Fn(&[OsString]) + Send + Sync>;

#[cfg(test)]
impl std::fmt::Debug for OnQuery {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_some() {
            "OnQuery(..)"
        } else {
            "OnQuery(None)"
        })
    }
}

/// A runner that answers each call and query it was given an answer for, and refuses
/// every other: it never falls back to the real program.
#[cfg(any(test, debug_assertions))]
#[derive(Debug, Default)]
pub struct FixtureExec {
    /// Behind a lock so a test can change an answer between two runs.
    answers: Mutex<Vec<(Call, FixtureAnswer)>>,
    /// The answers to queries, by their whole argv.
    queries: Mutex<Vec<(Vec<OsString>, FixtureAnswer)>>,
    /// Every query asked, in order, answered or refused.
    asked: Mutex<Vec<Vec<OsString>>>,
    /// Every start of Settings it answered as started, program first
    /// ([`Exec::open_settings_sources`]).
    settings_opened: Mutex<Vec<Vec<OsString>>>,
    /// Every launch of an app it answered as started, `systemd-run` first
    /// ([`Exec::launch`]).
    launched: Mutex<Vec<Vec<OsString>>>,
    /// The folder a launcher file is checked under, when a test gives one
    /// (`FixtureExec::launching_under`); none: the file is not looked at.
    launch_root: Option<PathBuf>,
    #[cfg(test)]
    on_query: OnQuery,
    /// How many calls were run (answered or refused), for a test that counts
    /// executions.
    runs: AtomicUsize,
}

#[cfg(any(test, debug_assertions))]
#[cfg_attr(not(test), expect(dead_code))] // see `Exec::Fixture`
impl FixtureExec {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn answering(mut self, call: Call, answer: FixtureAnswer) -> Self {
        self.answers
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner)
            .push((call, answer));
        self
    }

    /// The answer to the query whose argv, program first, is `argv`.
    pub fn answering_query(mut self, argv: Vec<OsString>, answer: FixtureAnswer) -> Self {
        self.queries
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner)
            .push((argv, answer));
        self
    }

    /// Calls `look` with each query's argv before answering it.
    #[cfg(test)]
    pub fn on_query(mut self, look: impl Fn(&[OsString]) + Send + Sync + 'static) -> Self {
        self.on_query = OnQuery(Some(Box::new(look)));
        self
    }

    /// Every query's argv, in the order they were asked.
    #[cfg(test)]
    pub fn queries(&self) -> Vec<Vec<OsString>> {
        self.asked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub fn into_exec(self) -> Exec {
        Exec::Fixture(Arc::new(self))
    }

    /// Shared, so a test can keep a handle to change an answer after the
    /// runner was handed over ([`Exec::Fixture`]).
    pub fn into_shared(self) -> Arc<Self> {
        Arc::new(self)
    }

    /// From now on `call` gets `answer`; a call with no answer yet is added.
    pub fn set_answer(&self, call: Call, answer: FixtureAnswer) {
        let mut answers = self.answers.lock().unwrap_or_else(PoisonError::into_inner);
        match answers
            .iter_mut()
            .find(|(given, _)| given.program == call.program && given.args == call.args)
        {
            Some(slot) => slot.1 = answer,
            None => answers.push((call, answer)),
        }
    }

    /// From now on the query whose argv is `argv` gets `answer`; one with no
    /// answer yet is added.
    #[cfg(all(test, feature = "net"))]
    pub fn set_query(&self, argv: Vec<OsString>, answer: FixtureAnswer) {
        let mut queries = self.queries.lock().unwrap_or_else(PoisonError::into_inner);
        match queries.iter_mut().find(|(given, _)| *given == argv) {
            Some(slot) => slot.1 = answer,
            None => queries.push((argv, answer)),
        }
    }

    /// Whether it was given [`ExecError::Missing`] for `program`.
    fn declares_missing(&self, program: Program) -> bool {
        let answers = self.answers.lock().unwrap_or_else(PoisonError::into_inner);
        answers.iter().any(|(call, answer)| {
            call.program == program && matches!(answer, FixtureAnswer::Error(ExecError::Missing(_)))
        })
    }

    /// How many calls this runner was asked to run, whatever the answer.
    #[cfg(test)]
    pub fn runs(&self) -> usize {
        self.runs.load(Ordering::Relaxed)
    }

    fn run(&self, call: &Call) -> Result<Output, ExecError> {
        self.runs.fetch_add(1, Ordering::Relaxed);
        // The exact call: the same program and arguments.
        let answers = self.answers.lock().unwrap_or_else(PoisonError::into_inner);
        let answer = answers
            .iter()
            .find(|(given, _)| given.program == call.program && given.args == call.args)
            .map(|(_, answer)| answer)
            .ok_or_else(|| ExecError::Refused(format!("no fixture for {}", call.line())))?;
        answer.within(call.program, call.limits)
    }

    /// A Flatpak run: answered by its whole argv, from the same answers
    /// as a query, and kept in [`queries`](Self::queries).
    #[cfg(feature = "net")]
    fn answer_argv(
        &self,
        argv: &[String],
        program: Program,
        limits: Limits,
    ) -> Result<Output, ExecError> {
        self.runs.fetch_add(1, Ordering::Relaxed);
        let argv: Vec<OsString> = argv.iter().map(OsString::from).collect();
        self.asked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(argv.clone());
        let queries = self.queries.lock().unwrap_or_else(PoisonError::into_inner);
        let answer = queries
            .iter()
            .find(|(given, _)| *given == argv)
            .map(|(_, answer)| answer)
            .ok_or_else(|| ExecError::Refused(format!("no fixture for {}", program.path())))?;
        answer.within(program, limits)
    }

    fn query(&self, query: &Query) -> Result<Output, ExecError> {
        self.runs.fetch_add(1, Ordering::Relaxed);
        let argv = query.argv.as_slice();
        self.asked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(argv.to_vec());
        #[cfg(test)]
        if let Some(look) = &self.on_query.0 {
            look(argv);
        }
        let queries = self.queries.lock().unwrap_or_else(PoisonError::into_inner);
        let answer = queries
            .iter()
            .find(|(given, _)| given.as_slice() == argv)
            .map(|(_, answer)| answer)
            .ok_or_else(|| {
                ExecError::Refused(format!(
                    "no fixture for {}",
                    query.argv.display_for_reading()
                ))
            })?;
        answer.within(Program::Pacman, QUERY_LIMITS)
    }
}

#[cfg(any(test, debug_assertions))]
impl FixtureAnswer {
    /// The answer as the real runner would give it under `limits`, so a
    /// fixture cannot answer what the real one would refuse: its two bounds.
    fn within(&self, program: Program, limits: Limits) -> Result<Output, ExecError> {
        match self {
            Self::Output {
                status,
                stdout,
                stderr,
            } => {
                if stdout.len() > limits.stdout_max {
                    return Err(ExecError::StdoutTooLarge(program));
                }
                let stderr_truncated = stderr.len() > limits.stderr_max;
                let kept = stderr.len().min(limits.stderr_max);
                Ok(Output {
                    status: *status,
                    stdout: stdout.clone(),
                    stderr: stderr[..kept].to_vec(),
                    stderr_truncated,
                })
            }
            Self::Error(error) => Err(error.clone()),
        }
    }
}

const READ_CHUNK: usize = 8192;

/// Chunks one [`Pipe::drain`] reads before it gives control back to the
/// poll loop, which checks the deadline. A child that writes as fast as it is
/// read (stderr past its cap is read and dropped) would otherwise never let
/// a drain reach the end of what is there.
const DRAIN_CHUNKS: usize = 16;

/// One of the child's two pipes: open until it reads EOF.
struct Pipe {
    fd: Option<OwnedFd>,
    data: Vec<u8>,
    /// Bytes kept at most (stdout: one more than the cap is an error).
    keep: usize,
    /// Reading stopped keeping bytes (stderr only).
    truncated: bool,
}

impl Pipe {
    fn new(fd: OwnedFd, keep: usize) -> io::Result<Self> {
        fcntl_setfl(&fd, OFlags::NONBLOCK)?;
        Ok(Self {
            fd: Some(fd),
            data: Vec::new(),
            keep,
            truncated: false,
        })
    }

    fn is_open(&self) -> bool {
        self.fd.is_some()
    }

    /// Reads what is there, at most [`DRAIN_CHUNKS`] chunks (a pipe that is
    /// still readable is polled again). `Ok(true)` when more than `keep`
    /// bytes came and the pipe must not be kept (`overflow_is_error`): the
    /// caller kills.
    fn drain(&mut self, overflow_is_error: bool) -> io::Result<bool> {
        let Some(fd) = &self.fd else {
            return Ok(false);
        };
        let mut chunk = [0u8; READ_CHUNK];
        for _ in 0..DRAIN_CHUNKS {
            match rustix::io::read(fd, &mut chunk) {
                Ok(0) => {
                    self.fd = None;
                    return Ok(false);
                }
                Ok(n) => {
                    let room = self.keep.saturating_sub(self.data.len());
                    if n > room {
                        if overflow_is_error {
                            return Ok(true);
                        }
                        self.truncated = true;
                    }
                    self.data.extend_from_slice(&chunk[..n.min(room)]);
                }
                Err(Errno::AGAIN) => return Ok(false),
                Err(Errno::INTR) => {}
                Err(errno) => return Err(errno.into()),
            }
        }
        Ok(false)
    }
}

/// A started child that is killed and reaped unless it was waited for.
struct Running {
    child: Child,
    pidfd: OwnedFd,
    reaped: bool,
    /// Killed with its whole process group: a child started in a group of
    /// its own whose own children must end with it (Flatpak's update under
    /// `systemd-inhibit`, [`Exec::flatpak`]).
    kill_group: bool,
}

impl Running {
    /// The child already ended: kills what it left in its group (a daemon
    /// the build started) and reaps it, giving its own status.
    fn end_group_and_reap(&mut self) -> io::Result<std::process::ExitStatus> {
        if self.kill_group && !self.reaped {
            // Not reaped yet, so the group's id is still the child's pid.
            let pid = Pid::from_raw(self.child.id() as i32).expect("a child has a positive pid");
            let _ = kill_process_group(pid, Signal::KILL);
        }
        let status = self.child.wait()?;
        self.reaped = true;
        Ok(status)
    }

    fn kill_and_reap(&mut self) {
        if !self.reaped {
            if self.kill_group {
                // The child leads the group and is not reaped yet, so the
                // group's id is still its pid, whether it runs or already
                // exited and a grandchild alone holds the group.
                let pid =
                    Pid::from_raw(self.child.id() as i32).expect("a child has a positive pid");
                let _ = kill_process_group(pid, Signal::KILL);
            }
            let _ = pidfd_send_signal(&self.pidfd, Signal::KILL);
            let _ = self.child.wait();
            self.reaped = true;
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.kill_and_reap();
    }
}

/// Which descriptor of one `poll` round an entry is.
#[derive(Clone, Copy)]
enum Which {
    Child,
    Stdout,
    Stderr,
}

/// A started child: its pidfd, taken before anything could reap it, and
/// its pipes.
struct Spawned {
    running: Running,
    stdin: Option<OwnedFd>,
    stdout: OwnedFd,
    stderr: OwnedFd,
}

/// The one way a process starts: [`ChildCommand`], and what it needs to
/// start a child with an input. A module of its own so that the language
/// keeps the [`Command`] it wraps out of the rest of this file: its field is
/// private to it.
mod child_command {
    use std::ffi::{OsStr, OsString};
    use std::io;
    use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd, RawFd};
    use std::os::unix::process::CommandExt;
    use std::process::{Child, Command, Stdio};

    use rustix::io::{fcntl_dupfd_cloexec, fcntl_setfd, FdFlags};

    use super::aur::MountPoints;
    use super::{
        new_session, reset_signals, ChildFds, DeathCheck, ParentDeath, ThreadDeath, INPUT_FD,
    };

    /// What a [`ChildCommand`] does in the child before its hardening: nothing
    /// (the test bus daemon), the signals reset ([`reset_signals`]), or those
    /// and a session of its own ([`new_session`]).
    #[derive(Clone, Copy)]
    enum Start {
        Plain,
        ResetSignals,
        NewSession,
    }

    /// Whether the child ends with the thread that starts it
    /// ([`ParentDeath`], [`ThreadDeath`]).
    enum Death {
        Never,
        WithParent,
        /// `SIGKILL` instead of `SIGTERM`, checked against the starting
        /// thread's pidfd ([`ThreadDeath`]): the base commit's pacman, PID 1
        /// of its namespace, which ignores a `SIGTERM` it has no handler
        /// for, and whose parent `getppid` cannot name.
        KilledWithThread,
        /// A test's: the parent the child checks for is `pid`, not this
        /// process, as if this process were already gone.
        #[cfg(test)]
        WithParentAs(rustix::process::Pid),
        /// A test's: the thread the child checks for is the one of this
        /// pidfd, not the starting one, as if that thread were already gone.
        #[cfg(test)]
        KilledWithThreadOf(OwnedFd),
    }

    /// A program about to start: the only way this module, and so the store,
    /// starts one. It wraps a [`Command`] and gives no access to it (no `Deref`,
    /// no getter, no generic `pre_exec`): what a child may be given is the
    /// methods below, each a narrow setting, and [`spawn`](Self::spawn) is the
    /// one place that registers the hooks, in a fixed order, with
    /// [`harden`](Self::harden) last and nothing after it. A process started
    /// without the hardening, or with a hook added after it, cannot be written;
    /// `no_process_starts_outside_child_command` checks that no other
    /// `Command::new` exists in `src/`.
    ///
    /// Every child gets the cleared environment of the module's rules
    /// (`LC_ALL=C`, `PATH=/usr/bin`) and `/` as its working directory.
    pub(super) struct ChildCommand {
        command: Command,
        start: Start,
        death: Death,
        /// What the child mounts before its hardening ([`base_mounts`](Self::base_mounts)).
        mounts: Option<MountPoints>,
        /// The descriptor the child finds at [`INPUT_FD`] ([`input_at_fd3`](Self::input_at_fd3)).
        input: Option<OwnedFd>,
    }

    /// The account a child runs as ([`ChildCommand::run_as`]).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(crate) struct RunAs {
        pub uid: u32,
        pub gid: u32,
    }

    impl ChildCommand {
        /// The one `Command::new` of the store.
        #[allow(clippy::disallowed_methods)] // the one place a process is built
        pub(super) fn new(program: impl AsRef<OsStr>) -> Self {
            let mut command = Command::new(program);
            command
                .env_clear()
                .env("LC_ALL", "C")
                .env("PATH", "/usr/bin")
                .current_dir("/");
            Self {
                command,
                start: Start::Plain,
                death: Death::Never,
                mounts: None,
                input: None,
            }
        }

        pub(super) fn arg(mut self, arg: impl AsRef<OsStr>) -> Self {
            self.command.arg(arg);
            self
        }

        pub(super) fn args<I, A>(mut self, args: I) -> Self
        where
            I: IntoIterator<Item = A>,
            A: AsRef<OsStr>,
        {
            self.command.args(args);
            self
        }

        /// One more variable than the two every child has (a stand-in's sandbox,
        /// a fake's settings).
        #[cfg(any(test, debug_assertions))]
        pub(super) fn env(mut self, name: impl AsRef<OsStr>, value: impl AsRef<OsStr>) -> Self {
            self.command.env(name, value);
            self
        }

        /// One variable of a user build (`makepkg`'s `HOME` and `PKGDEST`),
        /// in every build: the other [`env`](Self::env) is a test's and a
        /// debug build's.
        pub(super) fn build_env(mut self, name: &str, value: impl AsRef<OsStr>) -> Self {
            self.command.env(name, value);
            self
        }

        /// A window of the person's session (Settings): `variables`, the
        /// session's own, in place of `LC_ALL=C`, so the window opens on the
        /// person's display, in their language. `PATH=/usr/bin` stays.
        pub(super) fn session_env(mut self, variables: &[(&'static str, OsString)]) -> Self {
            self.command.env_remove("LC_ALL");
            for (name, value) in variables {
                self.command.env(name, value);
            }
            self
        }

        /// The working directory of a user build: `/` for every other child.
        pub(super) fn working_dir(mut self, dir: impl AsRef<std::path::Path>) -> Self {
            self.command.current_dir(dir);
            self
        }

        pub(super) fn stdin(mut self, stdin: Stdio) -> Self {
            self.command.stdin(stdin);
            self
        }

        pub(super) fn stdout(mut self, stdout: Stdio) -> Self {
            self.command.stdout(stdout);
            self
        }

        pub(super) fn stderr(mut self, stderr: Stdio) -> Self {
            self.command.stderr(stderr);
            self
        }

        /// Runs as `account`: `std` sets the child's groups to none (from
        /// root), then its gid, then its uid, before any hook.
        pub(super) fn run_as(mut self, account: RunAs) -> Self {
            self.command.gid(account.gid).uid(account.uid);
            self
        }

        /// A process group of its own: a terminal's signals never reach it.
        pub(super) fn own_process_group(mut self) -> Self {
            self.command.process_group(0);
            self
        }

        /// Its signals as a program started from a shell gets them
        /// ([`reset_signals`]).
        pub(super) fn reset_signals(mut self) -> Self {
            self.start = Start::ResetSignals;
            self
        }

        /// [`reset_signals`](Self::reset_signals), and a session of its own with
        /// no controlling terminal ([`new_session`]).
        pub(super) fn new_session(mut self) -> Self {
            self.start = Start::NewSession;
            self
        }

        /// `SIGTERM` when the thread that starts it ends, and no start at all
        /// when this process is already gone by the time the child runs
        /// ([`ParentDeath`]). Only for a child started from a thread that
        /// lives as long as the process: the root helper's main thread.
        pub(super) fn die_with_parent(mut self) -> Self {
            self.death = Death::WithParent;
            self
        }

        /// The AUR build's base commit only: the child, PID 1 of a PID
        /// namespace of its own in a private mount namespace, mounts its
        /// `/proc` and `/dev` ([`MountPoints::mount`]) before its hardening.
        pub(super) fn base_mounts(mut self, mounts: MountPoints) -> Self {
            self.mounts = Some(mounts);
            self
        }

        /// [`die_with_parent`](Self::die_with_parent) with `SIGKILL`, the
        /// child checking for the starting thread by its pidfd
        /// ([`ThreadDeath`]): the base commit's pacman only, started from a
        /// thread that waits for its end ([`Exec::start_base_commit`]), so
        /// the thread ends first only when the whole helper does.
        pub(super) fn killed_with_thread(mut self) -> Self {
            self.death = Death::KilledWithThread;
            self
        }

        /// [`die_with_parent`](Self::die_with_parent), the child checking
        /// for `parent` instead of this process.
        #[cfg(test)]
        pub(super) fn die_with_parent_as(mut self, parent: rustix::process::Pid) -> Self {
            self.death = Death::WithParentAs(parent);
            self
        }

        /// [`killed_with_thread`](Self::killed_with_thread), the child
        /// checking for the thread of `pidfd` instead of the starting one.
        #[cfg(test)]
        pub(super) fn killed_with_thread_of(mut self, pidfd: OwnedFd) -> Self {
            self.death = Death::KilledWithThreadOf(pidfd);
            self
        }

        /// `input` is the child's descriptor [`INPUT_FD`], open across `exec`:
        /// the only descriptor above 2 it keeps. Errors only when the copy a
        /// source at 0, 1 or 2 needs cannot be made.
        pub(super) fn input_at_fd3(mut self, input: OwnedFd) -> io::Result<Self> {
            // `std` sets the child's 0, 1 and 2 before the hooks: a source there
            // would be overwritten first.
            let input = if input.as_raw_fd() <= 2 {
                fcntl_dupfd_cloexec(&input, INPUT_FD)?
            } else {
                input
            };
            self.input = Some(input);
            Ok(self)
        }

        /// Starts the program. The hooks run in the child in this order, whatever
        /// the caller asked for: its signals ([`Start`]), its parent's death
        /// ([`Death`]), its mounts ([`MountPoints`]), then
        /// [`harden`](Self::harden), last. With an input,
        /// that last hook also places it at [`INPUT_FD`] and runs the program
        /// itself ([`InputStart`]).
        pub(super) fn spawn(mut self) -> io::Result<Child> {
            // SAFETY (each `pre_exec` below): `pre_exec`'s condition: the hook
            // runs in the forked child before `exec`, where only
            // async-signal-safe work is allowed. `reset_signals` makes one raw
            // `rt_sigprocmask` system call and one `signal` call per signal of
            // [`RESET_SIGNALS`], and `new_session` one `setsid` more, with no
            // allocation, no lock and no shared state. `ParentDeath::arm`
            // makes one raw `prctl` and one raw `getppid` system call, on a
            // copy of a pid read in the parent before the fork;
            // `ThreadDeath::arm` one raw `prctl` and one raw `poll`, with a
            // zero timeout, on a descriptor number copied before the fork
            // and a one-entry array on the stack.
            match self.start {
                Start::Plain => {}
                Start::ResetSignals => {
                    unsafe { self.command.pre_exec(reset_signals) };
                }
                Start::NewSession => {
                    unsafe { self.command.pre_exec(new_session) };
                }
            }
            // The starting thread's pidfd: open until the fork is over, so
            // the number the hook holds is that pidfd in the child.
            let mut thread_pidfd = None;
            let death = match std::mem::replace(&mut self.death, Death::Never) {
                Death::Never => None,
                // This process, read here, before the fork.
                Death::WithParent => Some(DeathCheck::Parent(ParentDeath::of_this_process(
                    rustix::process::Signal::TERM,
                ))),
                // This thread, opened here, on the thread that forks.
                Death::KilledWithThread => {
                    let pidfd = ThreadDeath::open_this_thread()?;
                    let death = ThreadDeath::of(&pidfd);
                    thread_pidfd = Some(pidfd);
                    Some(DeathCheck::Thread(death))
                }
                #[cfg(test)]
                Death::WithParentAs(parent) => Some(DeathCheck::Parent(ParentDeath {
                    parent,
                    signal: rustix::process::Signal::TERM,
                })),
                #[cfg(test)]
                Death::KilledWithThreadOf(pidfd) => {
                    let death = ThreadDeath::of(&pidfd);
                    thread_pidfd = Some(pidfd);
                    Some(DeathCheck::Thread(death))
                }
            };
            if let Some(death) = death {
                unsafe { self.command.pre_exec(move || death.arm()) };
            }
            // SAFETY: the same condition. `MountPoints::mount` makes
            // `fsopen`, `fsconfig`, `fsmount`, `move_mount`, `open_tree`,
            // `openat`, `fstat` and `close` system calls only, on
            // descriptors the parent opened and C strings that are
            // constants, with no allocation, no lock and no shared state.
            if let Some(mounts) = self.mounts.take() {
                unsafe { self.command.pre_exec(move || mounts.mount()) };
            }
            let mut input = None;
            let mut low_fds = None;
            if let Some(source) = self.input.take() {
                let start = InputStart::new(source, &self.command)?;
                low_fds = Some(LowFds::hold(&start.source)?);
                input = Some(start);
            }
            self.harden(input);
            let child = self.command.spawn();
            drop(low_fds);
            drop(thread_pidfd);
            child
        }

        /// The last hook of every child, so that only 0, 1, 2 and the input
        /// survive its `exec` ([`ChildFds`]). Hooks run in registration order.
        /// With an input, the hook places it, marks the rest and runs the
        /// program itself ([`InputStart::exec`]).
        fn harden(&mut self, input: Option<InputStart>) {
            let fds = ChildFds::new(input.as_ref().map(|_| INPUT_FD));
            match input {
                // SAFETY: `pre_exec`'s condition: the hook runs in the forked
                // child before `exec`, where only async-signal-safe work is
                // allowed. `ChildFds::mark` makes `close_range` and `fcntl`
                // system calls only, on a copy of the parent's values, with no
                // allocation, no lock and no shared state.
                None => {
                    unsafe { self.command.pre_exec(move || fds.mark()) };
                }
                // SAFETY: the same condition. `InputStart::exec` adds `fstat`,
                // `fcntl`, `dup2`, `close` and `execve` system calls, on
                // descriptors the child holds and on C strings made in the
                // parent, with no allocation and no lock.
                Some(input) => {
                    unsafe { self.command.pre_exec(move || input.exec(fds)) };
                }
            }
        }
    }

    /// The object an open descriptor names: its device and inode.
    pub(super) type ObjectId = (u64, u64);

    pub(super) fn object_id(fd: BorrowedFd<'_>) -> rustix::io::Result<ObjectId> {
        let stat = rustix::fs::fstat(fd)?;
        Ok((stat.st_dev as u64, stat.st_ino as u64))
    }

    /// A start with an input, and how its child puts it at [`INPUT_FD`] with
    /// no look at what the parent had there.
    ///
    /// The hazard. `std` reports a failed `exec` to the parent through a
    /// close-on-exec pipe it makes in the parent with `pipe2`, which takes the
    /// lowest free descriptors. Its writing end may be at 3 in the child: the
    /// number was free, or another thread of the store closed its own
    /// descriptor there while this start was under way (any file, socket or
    /// pipe of any thread). Placing the input at 3 replaces it, and `std`
    /// would write a failed `exec` into the input: the start would read as one
    /// that worked.
    ///
    /// The design. In the child, a single thread, nothing can change between
    /// two system calls, so the child needs no knowledge of the parent's
    /// descriptor 3: [`exec`](Self::exec) sets aside whatever is there (a
    /// close-on-exec copy, [`place_at_input_fd`]), puts the input there, marks
    /// the rest ([`ChildFds`]) and runs the program itself with `execve`, on
    /// the path, arguments and environment `std` would use ([`Image`]). If any
    /// of that fails, it puts descriptor 3 back as it found it
    /// ([`put_back`]) before returning the error, so `std` writes it to its
    /// own pipe, wherever that is. A start is never refused for what another
    /// thread does with its descriptors, and a failed `exec` is always an
    /// error.
    ///
    /// What the program gets at 3 is checked on the source: the child runs
    /// only if the descriptor it copies is the object the parent read from
    /// the input ([`InputStart::new`]). The source is ours, above 2, so no
    /// thread may close it; were one to, by a bug, the start is refused
    /// rather than handing over another thread's file.
    pub(super) struct InputStart {
        /// The input, at the number the parent holds it at (above 2).
        source: OwnedFd,
        /// The object it names, read in the parent.
        id: ObjectId,
        image: Image,
    }

    impl InputStart {
        fn new(source: OwnedFd, command: &Command) -> io::Result<Self> {
            let id = object_id(source.as_fd())?;
            let image = Image::new(command)?;
            Ok(Self { source, id, image })
        }

        /// The child's side, last, between `fork` and `exec`. Returns only an
        /// error, with descriptor 3 as it found it; on success `execve` does
        /// not return.
        fn exec(&self, fds: ChildFds) -> io::Result<()> {
            let aside = place_at_input_fd(self.source.as_fd(), self.id)?;
            let failed = match fds.mark() {
                Ok(()) => self.image.exec(),
                Err(error) => error,
            };
            put_back(aside);
            Err(failed)
        }
    }

    /// What [`place_at_input_fd`] found at [`INPUT_FD`], for [`put_back`].
    #[derive(Debug)]
    pub(super) enum Aside {
        /// The source itself: its close-on-exec flag was cleared.
        Source,
        /// Nothing.
        Free,
        /// Another descriptor, copied (close-on-exec) at this number.
        Moved(RawFd),
    }

    /// Puts `source` at descriptor [`INPUT_FD`] of the child, open across
    /// `exec` (a `dup2` clears close-on-exec on its copy). Runs between `fork`
    /// and `exec`, after `std` set 0, 1 and 2, in the child's one thread.
    ///
    /// Refused (`EBADF`) unless `source` still names `id`, the object the
    /// parent read from the input. Whatever is at 3 is replaced: a copy of it
    /// is set aside first, close-on-exec, for [`put_back`]. A source already
    /// at 3 only loses close-on-exec: a `dup2` onto itself would leave the
    /// flag set and the program would find 3 closed.
    pub(super) fn place_at_input_fd(source: BorrowedFd<'_>, id: ObjectId) -> io::Result<Aside> {
        if object_id(source)? != id {
            return Err(io::Error::from_raw_os_error(libc::EBADF));
        }
        if source.as_raw_fd() == INPUT_FD {
            fcntl_setfd(source, FdFlags::empty())?;
            return Ok(Aside::Source);
        }
        // SAFETY: `fcntl(F_DUPFD_CLOEXEC)` on a number is a plain system
        // call: a new descriptor above 3 naming what 3 names, or `EBADF`
        // when 3 is not open. Nothing is closed.
        let copy = unsafe { libc::fcntl(INPUT_FD, libc::F_DUPFD_CLOEXEC, INPUT_FD + 1) };
        let aside = if copy >= 0 {
            Aside::Moved(copy)
        } else {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(libc::EBADF) {
                return Err(error);
            }
            Aside::Free
        };
        // SAFETY: `dup2` is a plain system call on two numbers: `source` is
        // open (its borrow), and 3, set aside above, may be replaced.
        if unsafe { libc::dup2(source.as_raw_fd(), INPUT_FD) } == -1 {
            let error = io::Error::last_os_error();
            put_back(aside);
            return Err(error);
        }
        Ok(aside)
    }

    /// Undoes [`place_at_input_fd`]: descriptor 3 names again what it named
    /// (`std`'s error pipe, maybe), or is free again, and the copy set aside
    /// is closed. System calls only; their errors leave nothing better to do.
    pub(super) fn put_back(aside: Aside) {
        // SAFETY (each call): `dup2` and `close` are plain system calls on
        // numbers this function was handed by `place_at_input_fd`: 3, which
        // holds the input's copy, and the copy it set aside.
        match aside {
            Aside::Source => {}
            Aside::Free => unsafe {
                libc::close(INPUT_FD);
            },
            Aside::Moved(copy) => unsafe {
                libc::dup2(copy, INPUT_FD);
                libc::close(copy);
            },
        }
    }

    /// The program as a child with an input runs it itself
    /// ([`InputStart::exec`]): the path, the arguments and the environment
    /// `std` would run it with, made into C strings in the parent.
    /// `ChildCommand::new` clears the environment, so the variables set are
    /// all of it; the program must be an absolute path, which `execve`
    /// runs as `std`'s `execvp` would, with no `PATH` search.
    struct Image {
        /// What `argv` and `envp` point into: never read, kept alive.
        _strings: Vec<std::ffi::CString>,
        /// The path, then the arguments, then a null pointer.
        argv: Vec<*const libc::c_char>,
        /// `NAME=value` for each variable, then a null pointer.
        envp: Vec<*const libc::c_char>,
    }

    // SAFETY: the pointers name the heap buffers of `_strings`, which the
    // `Image` owns, never changes and frees only when dropped; they are only
    // read, by `execve` in a forked child.
    unsafe impl Send for Image {}
    unsafe impl Sync for Image {}

    impl Image {
        fn new(command: &Command) -> io::Result<Self> {
            use std::os::unix::ffi::OsStrExt;
            let invalid = || io::Error::from(io::ErrorKind::InvalidInput);
            let c_string = |bytes: Vec<u8>| std::ffi::CString::new(bytes).map_err(|_| invalid());
            let program = command.get_program().as_bytes();
            if !program.starts_with(b"/") {
                return Err(invalid());
            }
            let mut strings = vec![c_string(program.to_vec())?];
            for arg in command.get_args() {
                strings.push(c_string(arg.as_bytes().to_vec())?);
            }
            let argc = strings.len();
            for (name, value) in command.get_envs() {
                if let Some(value) = value {
                    strings.push(c_string(
                        [name.as_bytes(), b"=", value.as_bytes()].concat(),
                    )?);
                }
            }
            let pointers = |strings: &[std::ffi::CString]| {
                strings
                    .iter()
                    .map(|string| string.as_ptr())
                    .chain([std::ptr::null()])
                    .collect()
            };
            Ok(Self {
                argv: pointers(&strings[..argc]),
                envp: pointers(&strings[argc..]),
                _strings: strings,
            })
        }

        /// `execve`: returns only its error.
        fn exec(&self) -> io::Error {
            // SAFETY: `execve`'s conditions: a path and two null-terminated
            // arrays of NUL-terminated strings, all owned by `self` and alive
            // for the call. It is async-signal-safe (POSIX), and
            // `last_os_error` reads `errno`, with no allocation.
            unsafe { libc::execve(self.argv[0], self.argv.as_ptr(), self.envp.as_ptr()) };
            io::Error::last_os_error()
        }
    }

    /// The standard descriptors' numbers, 0 to 2, held while a child with an
    /// input starts.
    ///
    /// `std` makes its pipes in the parent with `pipe2`, which takes the
    /// lowest free numbers, and sets the child's 0, 1 and 2 with a `dup2`
    /// before any hook. In a store started with a standard descriptor closed,
    /// one of its pipes could get that number and be replaced there, its
    /// error pipe among them, which no hook could put back.
    /// [`hold`](Self::hold) dups the input until the lowest free descriptor is
    /// above 2: ours, so no other thread closes them during the start. The
    /// lock makes two starts with an input wait for each other, so that one
    /// never takes the other's copies for standard descriptors while they are
    /// being dropped.
    ///
    /// Descriptor 3 is not held: whatever is there in the child is set aside
    /// and put back on a failure ([`InputStart`]).
    ///
    /// Dropped once `spawn` has returned.
    pub(super) struct LowFds {
        // Before the lock: the copies are closed while it is still held.
        _held: Vec<OwnedFd>,
        _lock: std::sync::MutexGuard<'static, ()>,
    }

    /// A start with an input at a time.
    static LOW_FDS_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// The last standard descriptor.
    const LAST_STANDARD_FD: RawFd = 2;

    impl LowFds {
        /// Takes the lock, then a copy of `source` (close-on-exec) for each of
        /// the numbers from 0 to 2 that is free.
        pub(super) fn hold(source: &OwnedFd) -> io::Result<Self> {
            let lock = LOW_FDS_LOCK
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut held = Vec::new();
            loop {
                let copy = fcntl_dupfd_cloexec(source, 0)?;
                if copy.as_raw_fd() > LAST_STANDARD_FD {
                    break;
                }
                held.push(copy);
            }
            Ok(Self {
                _held: held,
                _lock: lock,
            })
        }
    }
}

use child_command::ChildCommand;
pub(crate) use child_command::RunAs;

/// Starts `path` (the program, or its stand-in) as `program` with `args`,
/// the cleared environment and `stdin`, and `fd3` at descriptor 3 when
/// given; in a process group of its own when `own_group` (a terminal's
/// signals then never reach it); ending with the calling thread when
/// `die_with_parent` ([`ParentDeath`]).
fn spawn<I, A>(
    path: &Path,
    program: Program,
    args: I,
    stdin: Stdio,
    fd3: Option<OwnedFd>,
    own_group: bool,
    die_with_parent: bool,
) -> Result<Spawned, ExecError>
where
    I: IntoIterator<Item = A>,
    A: AsRef<OsStr>,
{
    spawn_mounted(
        path,
        program,
        args,
        stdin,
        fd3,
        own_group,
        die_with_parent,
        None,
        None,
        &[],
    )
}

/// [`spawn`] as `account` ([`ChildCommand::run_as`]), with no input at
/// descriptor 3.
fn spawn_as<I, A>(
    path: &Path,
    program: Program,
    args: I,
    stdin: Stdio,
    own_group: bool,
    die_with_parent: bool,
    account: RunAs,
) -> Result<Spawned, ExecError>
where
    I: IntoIterator<Item = A>,
    A: AsRef<OsStr>,
{
    spawn_mounted(
        path,
        program,
        args,
        stdin,
        None,
        own_group,
        die_with_parent,
        None,
        Some(account),
        &[],
    )
}

/// How the base commit's pacman starts ([`Exec::start_base_commit`]):
/// killed (`SIGKILL`) when the thread that starts it ends, that thread
/// waiting for its end, and mounting `mounts` (none for a stand-in) before
/// its hardening.
struct BaseRun {
    mounts: Option<aur::MountPoints>,
}

/// [`spawn`], or the base commit's start when `base`, as `account` when
/// one is given.
#[allow(clippy::too_many_arguments)]
fn spawn_mounted<I, A>(
    path: &Path,
    program: Program,
    args: I,
    stdin: Stdio,
    fd3: Option<OwnedFd>,
    own_group: bool,
    die_with_parent: bool,
    base: Option<BaseRun>,
    account: Option<RunAs>,
    env: &[(&str, PathBuf)],
) -> Result<Spawned, ExecError>
where
    I: IntoIterator<Item = A>,
    A: AsRef<OsStr>,
{
    match std::fs::metadata(path) {
        Ok(meta) if meta.is_file() && meta.permissions().mode() & 0o111 != 0 => {}
        Ok(_) => return Err(ExecError::Missing(program)),
        Err(why) if why.kind() == io::ErrorKind::NotFound => {
            return Err(ExecError::Missing(program));
        }
        Err(why) => return Err(ExecError::Spawn(why.into())),
    }
    let mut command = ChildCommand::new(path)
        .args(args)
        .stdin(stdin)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .reset_signals();
    for (name, value) in env {
        command = command.build_env(name, value);
    }
    if own_group {
        command = command.own_process_group();
    }
    if die_with_parent {
        command = command.die_with_parent();
    }
    if let Some(account) = account {
        command = command.run_as(account);
    }
    if let Some(BaseRun { mounts }) = base {
        command = command.killed_with_thread();
        if let Some(mounts) = mounts {
            command = command.base_mounts(mounts);
        }
    }
    if let Some(fd3) = fd3 {
        command = command
            .input_at_fd3(fd3)
            .map_err(|why| ExecError::Io(why.kind()))?;
    }
    let mut child = command.spawn().map_err(|why| match why.kind() {
        io::ErrorKind::NotFound => ExecError::Missing(program),
        _ => ExecError::Spawn(why.into()),
    })?;
    let stdin = child.stdin.take().map(OwnedFd::from);
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    // Not reaped yet, so the pid is still this child's.
    let pid = Pid::from_raw(child.id() as i32).expect("a child has a positive pid");
    let pidfd = match pidfd_open(pid, PidfdFlags::empty()) {
        Ok(pidfd) => pidfd,
        Err(errno) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(ExecError::Io(io::Error::from(errno).kind()));
        }
    };
    let running = Running {
        child,
        pidfd,
        reaped: false,
        kill_group: false,
    };
    let (Some(stdout), Some(stderr)) = (stdout, stderr) else {
        return Err(ExecError::Io(io::ErrorKind::BrokenPipe));
    };
    Ok(Spawned {
        running,
        stdin,
        stdout: stdout.into(),
        stderr: stderr.into(),
    })
}

/// The signals each child gets back to their default action before `exec`
/// ([`reset_signals`]): the ones that interrupt or end a program. `std`
/// already does it for `SIGPIPE`.
const RESET_SIGNALS: [libc::c_int; 4] = [libc::SIGINT, libc::SIGQUIT, libc::SIGHUP, libc::SIGTERM];

/// The child's signals before `exec`: an empty mask, and [`RESET_SIGNALS`]
/// at their default action.
///
/// `std` hands a child the mask of the thread that starts it, and the root
/// helper blocks `SIGHUP`, `SIGTERM` and `SIGINT` to take them itself
/// (`src/helper/signals.rs`): pacman would inherit them blocked, and the
/// `SIGINT` that interrupts it would never arrive.
///
/// `exec` resets a caught signal to its default action, but keeps an
/// ignored one ignored. A store started with `SIGINT` ignored (a background
/// job of a non-interactive shell, `nohup`, some service managers) would
/// hand it ignored to pkexec and pacman, and a script cannot even trap a
/// signal ignored when it starts: nothing could interrupt them.
fn reset_signals() -> io::Result<()> {
    // SAFETY: rustix's conditions for `kernel_sigprocmask`. This is the
    // child between `fork` and `exec`, a single thread whose mask is about
    // to be the program's own: no code of the store runs in it after this.
    unsafe {
        rustix::runtime::kernel_sigprocmask(
            rustix::runtime::How::SETMASK,
            Some(&rustix::runtime::KernelSigSet::empty()),
        )
    }?;
    for signal in RESET_SIGNALS {
        // SAFETY: `signal` is async-signal-safe (POSIX), one `rt_sigaction`
        // system call through libc, with no allocation and no lock; `std`
        // makes the same call for `SIGPIPE` in this same child, before
        // this hook. It installs the default action, no handler: no code
        // of the store can run on a signal, and `exec` keeps the default
        // action for the program. None of these signals is one glibc
        // reserves for itself (it refuses those with `EINVAL`).
        if unsafe { libc::signal(signal, libc::SIG_DFL) } == libc::SIG_ERR {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

/// A child that ends with the thread that started it: `SIGTERM`
/// (`PR_SET_PDEATHSIG`), which nspawn turns into the container's end and
/// pasta into its own (`SIGKILL` for the base commit's pacman,
/// [`ThreadDeath`]). Without it, a root helper killed outright (`SIGKILL`,
/// the OOM killer) would leave a build's container running until its
/// `RuntimeMaxSec`, and pasta, in no scope, for good.
///
/// The kernel clears the signal when a process changes its credentials
/// (`commit_creds`): pasta's `--runas` does, so for pasta this covers only
/// the start, and the next build's sweep (`aur::build::sweep`) is what ends
/// one left behind.
///
/// The kernel sends it when the *thread* that forked the child ends, not the
/// process: a child must start from a thread that lives as long as the
/// process. The root helper starts its containers and pasta from its main
/// thread (`process_aur`).
///
/// A parent that died before the `prctl` sends nothing: the child was
/// already given to another process. So [`arm`](Self::arm) then checks that
/// the child's parent is still the pid read before the fork, and the start
/// fails (`ESRCH`) when it is not. That holds for a child in this process's
/// PID namespace only: in a namespace of its own, `getppid` is 0.
#[derive(Clone, Copy, Debug)]
struct ParentDeath {
    /// This process's pid, read in the parent before the fork.
    parent: Pid,
    /// What the child gets when that thread ends.
    signal: Signal,
}

impl ParentDeath {
    /// The parent's side, before the fork.
    fn of_this_process(signal: Signal) -> Self {
        Self {
            parent: rustix::process::getpid(),
            signal,
        }
    }

    /// The child's side, between `fork` and `exec`: two raw system calls,
    /// no allocation, no lock. `PR_SET_PDEATHSIG` survives the `exec` of a
    /// program that is neither setuid nor setgid nor given capabilities by
    /// its file (none of the programs that get it).
    fn arm(self) -> io::Result<()> {
        rustix::process::set_parent_process_death_signal(Some(self.signal))?;
        if rustix::process::getppid() != Some(self.parent) {
            return Err(io::Error::from_raw_os_error(libc::ESRCH));
        }
        Ok(())
    }
}

/// The base commit's pacman ends with the thread that started it:
/// `SIGKILL` (`PR_SET_PDEATHSIG`), as PID 1 of its own PID namespace drops a
/// `SIGTERM` it has no handler for.
///
/// [`ParentDeath`]'s check cannot see its parent: in a PID namespace of its
/// own, `getppid` is 0. So the thread opens a pidfd of itself before the
/// fork (`pidfd_open(gettid(), PIDFD_THREAD)`: the signal follows the
/// forking thread, not the process), and the child, once its signal is set,
/// polls it with a zero timeout: readable means that thread already ended,
/// so the signal was never sent, and the start fails (`ESRCH`). A poll that
/// fails fails the start too. The pidfd is close-on-exec (the kernel opens
/// every pidfd so) and the hardening marks it again: pacman never holds it.
///
/// `PIDFD_THREAD` came with Linux 6.9 (Arch's `linux` and `linux-lts` are
/// past it). An older kernel refuses it (`EINVAL`), and the base commit then
/// does not start, with no fallback: a process pidfd would see the helper,
/// not the thread the signal follows, and `getppid` sees nothing.
///
/// What is left is the kernel's own order: a thread that ends takes its
/// children's death signals (`forget_original_parent`) a few instructions
/// before its pidfd turns readable, both under the task list's lock. A
/// child whose `prctl` and `poll` both fall between those two writes starts
/// with no signal. The thread waits inside the spawn until pacman's `exec`,
/// so it ends there only with the whole helper.
#[derive(Clone, Copy, Debug)]
struct ThreadDeath {
    /// The starting thread's pidfd, held open by the parent across the
    /// fork ([`open_this_thread`](Self::open_this_thread)).
    pidfd: RawFd,
}

impl ThreadDeath {
    /// The parent's side, on the thread that forks, before the fork: its
    /// pidfd, which the caller keeps open until the spawn returned.
    fn open_this_thread() -> io::Result<OwnedFd> {
        let thread = PidfdFlags::from_bits_retain(libc::PIDFD_THREAD as _);
        Ok(pidfd_open(rustix::thread::gettid(), thread)?)
    }

    fn of(pidfd: &OwnedFd) -> Self {
        Self {
            pidfd: pidfd.as_raw_fd(),
        }
    }

    /// The child's side, between `fork` and `exec`: two raw system calls,
    /// no allocation, no lock.
    fn arm(self) -> io::Result<()> {
        rustix::process::set_parent_process_death_signal(Some(Signal::KILL))?;
        // SAFETY: the parent holds the pidfd open until the spawn returned,
        // and this child's copy stays open until its `exec`.
        let pidfd = unsafe { BorrowedFd::borrow_raw(self.pidfd) };
        if thread_ended(pidfd)? {
            return Err(io::Error::from_raw_os_error(libc::ESRCH));
        }
        Ok(())
    }
}

/// The child's death check, either kind, for its one hook.
#[derive(Clone, Copy, Debug)]
enum DeathCheck {
    Parent(ParentDeath),
    Thread(ThreadDeath),
}

impl DeathCheck {
    fn arm(self) -> io::Result<()> {
        match self {
            Self::Parent(death) => death.arm(),
            Self::Thread(death) => death.arm(),
        }
    }
}

/// Whether the thread of `pidfd` (a `PIDFD_THREAD` one) has ended: its
/// pidfd readable, polled with a zero timeout. Any answer but "not yet"
/// counts as ended, an error as the error.
fn thread_ended(pidfd: BorrowedFd<'_>) -> io::Result<bool> {
    let mut fds = [PollFd::new(&pidfd, PollFlags::IN)];
    let now = Timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    Ok(poll(&mut fds, Some(&now))? != 0)
}

/// The soft limit on open descriptors, [`ChildFds`]' fallback never goes
/// past: Linux's own default ceiling (`fs.nr_open`) stands for an unlimited
/// soft limit.
const FALLBACK_FD_CEILING: u32 = 1 << 20;

/// The first descriptor a child may not keep: 0, 1 and 2 are `std`'s own
/// (set before the hooks).
const FIRST_MARKED_FD: u32 = 3;

/// What every child of this module is left with at `exec`: descriptors 0, 1
/// and 2, and `keep` (the one a spawn placed for the program,
/// [`INPUT_FD`]); every other descriptor is marked close-on-exec by
/// [`ChildFds::mark`], in the child, whatever the parent left open without
/// the flag (a library that opens a file with a plain `open`, as Mesa does
/// for its driver configuration while a window is drawn). It would
/// otherwise reach the program, which may be `pkexec` and then the root
/// helper.
#[derive(Clone, Copy, Debug)]
struct ChildFds {
    keep: Option<RawFd>,
    /// The soft descriptor limit, read in the parent before the fork: the
    /// fallback walks up to it with no `/proc` read in the child.
    limit: u32,
    /// A test's switch: `close_range` answers `ENOSYS`.
    #[cfg(test)]
    no_close_range: bool,
}

#[cfg(test)]
thread_local! {
    /// A test's switch, per thread (the tests run in parallel): the
    /// children this thread starts find `close_range` answering `ENOSYS`.
    static NO_CLOSE_RANGE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

impl ChildFds {
    /// The parent's side, before the fork.
    fn new(keep: Option<RawFd>) -> Self {
        assert!(
            keep.is_none_or(|keep| keep >= FIRST_MARKED_FD as RawFd),
            "a descriptor to keep is above 2"
        );
        let limit = match rustix::process::getrlimit(rustix::process::Resource::Nofile).current {
            Some(limit) => u32::try_from(limit).unwrap_or(u32::MAX),
            None => FALLBACK_FD_CEILING,
        };
        Self {
            keep,
            limit: limit.min(FALLBACK_FD_CEILING),
            #[cfg(test)]
            no_close_range: NO_CLOSE_RANGE.with(std::cell::Cell::get),
        }
    }

    /// The child's side, between `fork` and `exec`: one or two
    /// `close_range` calls, or, when the kernel has none (`ENOSYS`, or
    /// `EINVAL` for a flag it lacks: Linux 5.9 and 5.10), one `fcntl` per
    /// descriptor up to the limit. System calls only: no allocation, no
    /// lock, no `/proc` read.
    ///
    /// Marked, never closed: `std` reports a failed `exec` to the parent
    /// through a close-on-exec pipe it keeps open until then, and a closed
    /// one would turn a failed `exec` into a success. Marking is equivalent
    /// to closing for the program (`exec` closes each marked descriptor
    /// before its first instruction) and leaves that pipe to its job.
    fn mark(self) -> io::Result<()> {
        match self.mark_ranges() {
            Err(error) if matches!(error.raw_os_error(), Some(libc::ENOSYS | libc::EINVAL)) => {
                self.mark_each()
            }
            done => done,
        }
    }

    /// The ranges `close_range` is given: from [`FIRST_MARKED_FD`] to the
    /// end, around `keep`. The first error stops it.
    fn mark_ranges(self) -> io::Result<()> {
        #[cfg(test)]
        if self.no_close_range {
            return Err(io::Error::from_raw_os_error(libc::ENOSYS));
        }
        let Some(keep) = self.keep else {
            return close_range_cloexec(FIRST_MARKED_FD, u32::MAX);
        };
        let keep = keep as u32;
        if keep > FIRST_MARKED_FD {
            close_range_cloexec(FIRST_MARKED_FD, keep - 1)?;
        }
        close_range_cloexec(keep + 1, u32::MAX)
    }

    /// The fallback: `FD_CLOEXEC` on each descriptor from [`FIRST_MARKED_FD`]
    /// below the limit, `keep` skipped. A descriptor that is not open
    /// (`EBADF`) is nothing to mark.
    fn mark_each(self) -> io::Result<()> {
        for fd in FIRST_MARKED_FD..self.limit {
            if Some(fd as RawFd) == self.keep {
                continue;
            }
            // SAFETY: `fcntl(F_SETFD)` is a plain system call (async-signal-safe,
            // no pointer, no allocation); it sets a flag on a descriptor
            // this child holds, or fails with `EBADF`.
            let done = unsafe { libc::fcntl(fd as RawFd, libc::F_SETFD, libc::FD_CLOEXEC) };
            if done == -1 && io::Error::last_os_error().raw_os_error() != Some(libc::EBADF) {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(())
    }
}

/// `close_range(first, last, CLOSE_RANGE_CLOEXEC)`: the flag set on every
/// open descriptor from `first` to `last`.
fn close_range_cloexec(first: u32, last: u32) -> io::Result<()> {
    // SAFETY: `close_range` is a plain system call: three integer
    // arguments, no pointer, no allocation, no lock, so it is
    // async-signal-safe and may run between `fork` and `exec`. It only sets
    // a flag on descriptors this child holds; none is closed or reused.
    // Called through `syscall`, not glibc's wrapper (newer than the kernel
    // call). `last_os_error` reads `errno`, with no allocation.
    let done = unsafe {
        libc::syscall(
            libc::SYS_close_range,
            libc::c_long::from(first),
            libc::c_long::from(last),
            libc::c_long::from(libc::CLOSE_RANGE_CLOEXEC),
        )
    };
    if done == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// How a reaped child ended.
fn exit_kind(status: std::process::ExitStatus) -> ExitKind {
    match (status.code(), status.signal()) {
        (Some(code), _) => ExitKind::Code(code),
        (None, Some(signal)) => ExitKind::Signal(signal),
        (None, None) => ExitKind::Code(-1),
    }
}

/// The time left to `deadline`, as `poll` takes it.
fn time_left(deadline: Instant, now: Instant) -> Timespec {
    let left = deadline.saturating_duration_since(now);
    Timespec {
        tv_sec: left.as_secs() as _,
        tv_nsec: left.subsec_nanos() as _,
    }
}

/// Starts `call` at `path` (its program, or the program's stand-in) with
/// `input` (stdin closed without one) and waits for it within its limits.
/// `on_spawn` gets the child's pid right after the start (a test uses it to
/// prove the child was reaped).
fn run_real(
    path: &Path,
    call: &Call,
    input: Option<CallInput>,
    on_spawn: impl FnOnce(u32),
) -> Result<Output, ExecError> {
    run_bounded(
        path,
        call.program,
        call.args,
        call.limits,
        input,
        false,
        on_spawn,
    )
}

/// Starts `program` at `path` (the program, or its stand-in) with `args`
/// and `input` (stdin closed without one), and waits for it within
/// `limits`: what [`run_real`] does for a call and [`Exec::query`] for a
/// query. With `own_group`, the child runs in a process group of its own,
/// killed whole at the deadline or past a cap, so a grandchild that would
/// outlive it ends with it too ([`Exec::flatpak`]).
fn run_bounded<I, A>(
    path: &Path,
    program: Program,
    args: I,
    limits: Limits,
    input: Option<CallInput>,
    own_group: bool,
    on_spawn: impl FnOnce(u32),
) -> Result<Output, ExecError>
where
    I: IntoIterator<Item = A>,
    A: AsRef<OsStr>,
{
    run_bounded_env(path, program, args, limits, input, own_group, &[], on_spawn)
}

/// [`run_bounded`] with `env` more variables than the two every child has
/// (a Flatpak run's `HOME` and `XDG_DATA_HOME`, [`FlatpakEnv`]).
#[allow(clippy::too_many_arguments)]
fn run_bounded_env<I, A>(
    path: &Path,
    program: Program,
    args: I,
    limits: Limits,
    input: Option<CallInput>,
    own_group: bool,
    env: &[(&str, PathBuf)],
    on_spawn: impl FnOnce(u32),
) -> Result<Output, ExecError>
where
    I: IntoIterator<Item = A>,
    A: AsRef<OsStr>,
{
    let (stdin, fd3) = match input {
        Some(CallInput { stdin, fd3 }) => {
            // Both from their start, whatever the caller read or wrote.
            for fd in [&stdin, &fd3] {
                rustix::fs::seek(fd, SeekFrom::Start(0))
                    .map_err(|errno| ExecError::Io(io::Error::from(errno).kind()))?;
            }
            (Stdio::from(stdin), Some(fd3))
        }
        None => (Stdio::null(), None),
    };
    let Spawned {
        mut running,
        stdin: _,
        stdout,
        stderr,
    } = spawn_mounted(
        path, program, args, stdin, fd3, own_group, false, None, None, env,
    )?;
    running.kill_group = own_group;
    on_spawn(running.child.id());
    let io_error = |why: io::Error| ExecError::Io(why.kind());
    let mut out = Pipe::new(stdout, limits.stdout_max).map_err(io_error)?;
    let mut err = Pipe::new(stderr, limits.stderr_max).map_err(io_error)?;
    let deadline = Instant::now() + limits.timeout;
    let mut exited = false;

    while !(exited && !out.is_open() && !err.is_open()) {
        let now = Instant::now();
        if now >= deadline {
            running.kill_and_reap();
            return Err(ExecError::TimedOut(program));
        }
        let wait = time_left(deadline, now);
        let mut which: Vec<Which> = Vec::with_capacity(3);
        let mut fds: Vec<PollFd<'_>> = Vec::with_capacity(3);
        if !exited {
            which.push(Which::Child);
            fds.push(PollFd::new(&running.pidfd, PollFlags::IN));
        }
        if let Some(fd) = &out.fd {
            which.push(Which::Stdout);
            fds.push(PollFd::new(fd, PollFlags::IN));
        }
        if let Some(fd) = &err.fd {
            which.push(Which::Stderr);
            fds.push(PollFd::new(fd, PollFlags::IN));
        }
        match poll(&mut fds, Some(&wait)) {
            Ok(_) => {}
            Err(Errno::INTR) => continue,
            Err(errno) => {
                running.kill_and_reap();
                return Err(io_error(errno.into()));
            }
        }
        let ready: Vec<Which> = which
            .into_iter()
            .zip(&fds)
            .filter(|(_, fd)| !fd.revents().is_empty())
            .map(|(which, _)| which)
            .collect();
        drop(fds);
        for which in ready {
            match which {
                Which::Child => exited = true,
                Which::Stdout => match out.drain(true) {
                    Ok(false) => {}
                    Ok(true) => {
                        running.kill_and_reap();
                        return Err(ExecError::StdoutTooLarge(program));
                    }
                    Err(why) => {
                        running.kill_and_reap();
                        return Err(io_error(why));
                    }
                },
                Which::Stderr => {
                    if let Err(why) = err.drain(false) {
                        running.kill_and_reap();
                        return Err(io_error(why));
                    }
                }
            }
        }
    }

    let status = running.child.wait().map_err(io_error)?;
    running.reaped = true;
    Ok(Output {
        status: exit_kind(status),
        stdout: out.data,
        stderr: err.data,
        stderr_truncated: err.truncated,
    })
}

/// How long a root call's group has between its `SIGTERM` and its
/// `SIGKILL`.
pub const ROOT_TERM_GRACE: Duration = Duration::from_secs(5);

/// [`Exec::run_root`]'s wait: [`run_bounded_env`]'s, with a silence
/// deadline besides the total one, both caps refusing, and a `SIGTERM`
/// first at a deadline.
fn run_root_bounded(
    path: &Path,
    program: Program,
    args: &[String],
    limits: RootLimits,
) -> Result<Output, ExecError> {
    let Spawned {
        mut running,
        stdin: _,
        stdout,
        stderr,
    } = spawn_mounted(
        path,
        program,
        args,
        Stdio::null(),
        None,
        true,
        false,
        None,
        None,
        &[],
    )?;
    running.kill_group = true;
    let io_error = |why: io::Error| ExecError::Io(why.kind());
    let mut out = Pipe::new(stdout, limits.stdout_max).map_err(io_error)?;
    let mut err = Pipe::new(stderr, limits.stderr_max).map_err(io_error)?;
    let started = Instant::now();
    let total = started + limits.total;
    let mut last_byte = started;
    let mut exited = false;

    while !(exited && !out.is_open() && !err.is_open()) {
        let now = Instant::now();
        let deadline = match limits.inactivity {
            Some(silence) if !exited => total.min(last_byte + silence),
            _ => total,
        };
        if now >= deadline {
            terminate_then_kill(&mut running);
            return Err(ExecError::TimedOut(program));
        }
        let wait = time_left(deadline, now);
        let mut which: Vec<Which> = Vec::with_capacity(3);
        let mut fds: Vec<PollFd<'_>> = Vec::with_capacity(3);
        if !exited {
            which.push(Which::Child);
            fds.push(PollFd::new(&running.pidfd, PollFlags::IN));
        }
        if let Some(fd) = &out.fd {
            which.push(Which::Stdout);
            fds.push(PollFd::new(fd, PollFlags::IN));
        }
        if let Some(fd) = &err.fd {
            which.push(Which::Stderr);
            fds.push(PollFd::new(fd, PollFlags::IN));
        }
        match poll(&mut fds, Some(&wait)) {
            Ok(_) => {}
            Err(Errno::INTR) => continue,
            Err(errno) => {
                running.kill_and_reap();
                return Err(io_error(errno.into()));
            }
        }
        let ready: Vec<Which> = which
            .into_iter()
            .zip(&fds)
            .filter(|(_, fd)| !fd.revents().is_empty())
            .map(|(which, _)| which)
            .collect();
        drop(fds);
        for which in ready {
            let (pipe, too_large) = match which {
                Which::Child => {
                    exited = true;
                    continue;
                }
                Which::Stdout => (&mut out, ExecError::StdoutTooLarge(program)),
                Which::Stderr => (&mut err, ExecError::StderrTooLarge(program)),
            };
            let before = pipe.data.len();
            match pipe.drain(true) {
                Ok(false) => {}
                Ok(true) => {
                    running.kill_and_reap();
                    return Err(too_large);
                }
                Err(why) => {
                    running.kill_and_reap();
                    return Err(io_error(why));
                }
            }
            if pipe.data.len() > before {
                last_byte = Instant::now();
            }
        }
    }

    let status = running.child.wait().map_err(io_error)?;
    running.reaped = true;
    Ok(Output {
        status: exit_kind(status),
        stdout: out.data,
        stderr: err.data,
        stderr_truncated: false,
    })
}

/// A root call past a deadline: `SIGTERM` to its group, then, once it
/// ended or after [`ROOT_TERM_GRACE`], `SIGKILL` to the group and the reap.
fn terminate_then_kill(running: &mut Running) {
    if running.reaped {
        return;
    }
    // Not reaped, so the group's id is still the child's pid.
    let pid = Pid::from_raw(running.child.id() as i32).expect("a child has a positive pid");
    let _ = kill_process_group(pid, Signal::TERM);
    let grace = Instant::now() + ROOT_TERM_GRACE;
    loop {
        let now = Instant::now();
        if now >= grace {
            break;
        }
        let mut fds = [PollFd::new(&running.pidfd, PollFlags::IN)];
        // The child's end, the grace's end or an error: `SIGKILL` next.
        if poll(&mut fds, Some(&time_left(grace, now))) != Err(Errno::INTR) {
            break;
        }
    }
    running.kill_and_reap();
}

/// What a root run's stdin is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MutationStdin {
    /// Closed (`/dev/null`): a print or a download, which answer nothing
    /// from stdin.
    Null,
    /// A pipe whose writing end the caller takes
    /// ([`RunningMutation::take_stdin`]): the commit guard's.
    Pipe,
}

/// Why a [`Mutation`] was not made.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MutationRefused {
    #[error("not pacman: {0:?}")]
    Program(OsString),
    #[error("refused by the allow-list: {0}")]
    Argv(GuardError),
}

/// A root pacman run of the root helper: an [`Argv`] a builder made, which
/// [`check_argv_for`] passes for `stage` and the helper's own transaction.
/// The constructor checks it again whatever builder made it, so an argv
/// of the user's own stages, another stage or another transaction cannot
/// run as root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mutation {
    argv: Argv,
    stage: Stage,
    stdin: MutationStdin,
    /// `false` for a commit (`-Su`, `-Rs`, the keyring's or the AUR's `-U`): past the
    /// point of no return it is never sent `SIGINT`, dropped or not.
    interruptible: bool,
}

impl Mutation {
    pub fn new(
        stage: Stage,
        argv: Argv,
        own: &TransactionId,
        stdin: MutationStdin,
    ) -> Result<Self, MutationRefused> {
        if argv.program() != OsStr::new(Program::Pacman.path()) {
            return Err(MutationRefused::Program(argv.program().to_owned()));
        }
        check_argv_for(stage, argv.as_slice(), own).map_err(MutationRefused::Argv)?;
        let interruptible = !matches!(
            stage,
            Stage::Commit
                | Stage::RemoveCommit
                | Stage::RemoveTargetsCommit
                | Stage::KeyringInstall
                | Stage::BuiltInstall
        );
        Ok(Self {
            argv,
            stage,
            stdin,
            interruptible,
        })
    }
}

/// The stages pacman runs as the user ([`Query`]): print-mode plans on the
/// private copy (an install's, a removal's), which take no lock and change
/// nothing. None of them runs as root (`no_user_query_stage_runs_as_root`
/// pins it).
pub const USER_QUERY_STAGES: [Stage; 3] = [
    Stage::Plan,
    Stage::RemovePreview,
    Stage::RemoveTargetsPreview,
];

/// The bounds of a query. A plan prints one short line per package, the
/// pending updates of a whole system included; pacman answers in seconds.
pub const QUERY_LIMITS: Limits = Limits {
    timeout: Duration::from_secs(60),
    stdout_max: 4 * 1024 * 1024,
    stderr_max: 64 * 1024,
};

/// Why a [`Query`] was not made.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum QueryRefused {
    #[error("not pacman: {0:?}")]
    Program(OsString),
    #[error("{0:?} does not run as the user")]
    Stage(Stage),
    #[error("refused by the allow-list: {0}")]
    Argv(GuardError),
}

/// A user-run pacman query: an [`Argv`] a builder made, for one of
/// [`USER_QUERY_STAGES`], which [`check_argv`] passes for that stage. The
/// constructor checks it again whatever builder made it, so a root stage's
/// argv, or an argv another stage allows, cannot run here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Query {
    argv: Argv,
}

impl Query {
    pub fn new(stage: Stage, argv: Argv) -> Result<Self, QueryRefused> {
        check_query(stage, argv.as_slice())?;
        Ok(Self { argv })
    }

    pub fn argv(&self) -> &Argv {
        &self.argv
    }
}

/// [`Query::new`]'s checks, on the whole argv: pacman, a user stage of the
/// list, and the stage's allow-list.
fn check_query(stage: Stage, parts: &[OsString]) -> Result<(), QueryRefused> {
    let program = parts.first().map(OsString::as_os_str).unwrap_or_default();
    if program != OsStr::new(Program::Pacman.path()) {
        return Err(QueryRefused::Program(program.to_owned()));
    }
    if !USER_QUERY_STAGES.contains(&stage) {
        return Err(QueryRefused::Stage(stage));
    }
    check_argv(stage, parts).map_err(QueryRefused::Argv)
}

/// The most bytes one relayed line holds, its cut mark included.
pub const RELAY_LINE_MAX: usize = 4 * 1024;

/// The most bytes relayed from one run, both streams together; then one
/// [`Relayed::Stopped`], and nothing more.
pub const RELAY_TOTAL_MAX: u64 = 64 * 1024 * 1024;

/// What a cut line ends with.
pub const RELAY_CUT_MARK: &str = "\u{2026}";

/// One of a child's two output streams.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stream {
    Stdout,
    Stderr,
}

/// What a run relays to the app, line by line (design section 6, bounded
/// output).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Relayed {
    /// One line, escapes and control characters removed, at most
    /// [`RELAY_LINE_MAX`] bytes; `cut` when the line was longer, and then it
    /// ends with [`RELAY_CUT_MARK`].
    Line {
        stream: Stream,
        text: String,
        cut: bool,
    },
    /// The relay reached [`RELAY_TOTAL_MAX`]: said once, then nothing.
    Stopped,
}

/// Splits a run's output into the lines relayed to the app, within the
/// per-line and total bounds. It keeps at most four lines' worth of raw
/// bytes per stream (the escapes it drops need room), whatever the run
/// prints.
#[derive(Debug)]
pub struct Relay {
    line_max: usize,
    total_max: u64,
    total: u64,
    stopped: bool,
    lines: [(Vec<u8>, bool); 2],
}

impl Default for Relay {
    fn default() -> Self {
        Self::with_caps(RELAY_LINE_MAX, RELAY_TOTAL_MAX)
    }
}

impl Relay {
    /// A relay with other bounds: tests only reach the total this way.
    fn with_caps(line_max: usize, total_max: u64) -> Self {
        Self {
            line_max,
            total_max,
            total: 0,
            stopped: false,
            lines: [(Vec::new(), false), (Vec::new(), false)],
        }
    }

    /// The lines `bytes` completed on `stream`.
    pub fn push(&mut self, stream: Stream, bytes: &[u8]) -> Vec<Relayed> {
        let mut out = Vec::new();
        for &byte in bytes {
            if byte == b'\n' {
                self.end_line(stream, &mut out);
            } else {
                // Room for the escapes the cleaning drops; the text is held
                // to `line_max` once cleaned.
                let keep = self.line_max.saturating_mul(4);
                let (line, cut) = &mut self.lines[stream as usize];
                if line.len() < keep {
                    line.push(byte);
                } else {
                    *cut = true;
                }
            }
        }
        out
    }

    /// The unfinished lines, at the end of the run.
    pub fn finish(&mut self) -> Vec<Relayed> {
        let mut out = Vec::new();
        for stream in [Stream::Stdout, Stream::Stderr] {
            if !self.lines[stream as usize].0.is_empty() || self.lines[stream as usize].1 {
                self.end_line(stream, &mut out);
            }
        }
        out
    }

    fn end_line(&mut self, stream: Stream, out: &mut Vec<Relayed>) {
        let (raw, cut) = std::mem::take(&mut self.lines[stream as usize]);
        if self.stopped {
            return;
        }
        let mut text = clean_line(&raw);
        // Invalid UTF-8 grows when replaced: the bound is on the text.
        let cut = cut || text.len() > self.line_max;
        if cut {
            let room = self.line_max.saturating_sub(RELAY_CUT_MARK.len());
            let mut end = text.len().min(room);
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            text.truncate(end);
            text.push_str(RELAY_CUT_MARK);
        }
        let size = text.len() as u64 + 1;
        if self.total + size > self.total_max {
            self.stopped = true;
            out.push(Relayed::Stopped);
            return;
        }
        self.total += size;
        out.push(Relayed::Line { stream, text, cut });
    }
}

/// A line as text: invalid UTF-8 replaced, escape sequences, NUL and other
/// control characters (a tab excepted) removed. Every text of the root
/// helper the app shows goes through it, whatever the helper cleaned.
pub(crate) fn clean_line(raw: &[u8]) -> String {
    let text = String::from_utf8_lossy(raw);
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' => {
                // CSI (`ESC [` ... a final byte) and OSC (`ESC ]` ... BEL or
                // `ESC \\`) are dropped whole; any other escape, the letter
                // after it.
                match chars.next() {
                    Some('[') => {
                        for c in chars.by_ref() {
                            if ('\u{40}'..='\u{7e}').contains(&c) {
                                break;
                            }
                        }
                    }
                    Some(']') => {
                        while let Some(c) = chars.next() {
                            if c == '\u{7}' {
                                break;
                            }
                            if c == '\u{1b}' && chars.peek() == Some(&'\\') {
                                chars.next();
                                break;
                            }
                        }
                    }
                    _ => {}
                }
            }
            '\t' => out.push(c),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

/// What a running mutation has to say, one thing per [`RunningMutation::next`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MutationEvent {
    /// Bytes read from one stream, as read (the caller keeps its own
    /// transcript, with its own cap), and the relay lines they completed.
    Output {
        stream: Stream,
        bytes: Vec<u8>,
        relayed: Vec<Relayed>,
    },
    /// The caller's descriptor `watch[index]` is readable or hung up.
    Ready(usize),
    /// The caller's deadline passed. Nothing was killed or interrupted.
    Deadline,
    /// The child exited and both its streams ended: the last event.
    /// `relayed` holds what was left of an unfinished line.
    Finished {
        status: ExitKind,
        relayed: Vec<Relayed>,
    },
}

/// A root run that was started ([`Exec::start`]). The caller reads it with
/// [`next`](Self::next) until [`MutationEvent::Finished`]. Nothing here
/// kills it on a timer: [`interrupt`](Self::interrupt) sends `SIGINT`
/// through the pidfd, as pacman's own interruption. Dropped while the
/// child runs, it is interrupted the same way and reaped; a commit and the
/// commit unit are only waited for, their stdin closed.
///
/// The base commit ([`Exec::start_base_commit`]) is the one exception: a
/// stop of it always ends in `SIGKILL`. pacman is PID 1 of its namespace,
/// where a signal it has no handler for is dropped: it handles `SIGINT`
/// and `SIGHUP` (pacman 7.1, `sighandler.c`), but only from just after its
/// start until its cleanup, and a hook may never end. So [`next`](Self::next)
/// sends `SIGKILL` [`BASE_KILL_AFTER`] after the `SIGINT`, and a drop sends
/// it at once. The base is deleted after any stop: nothing of it is kept
/// consistent.
pub struct RunningMutation {
    running: Running,
    stdin: Option<OwnedFd>,
    stdout: Option<OwnedFd>,
    stderr: Option<OwnedFd>,
    exited: bool,
    relay: Relay,
    /// `false` for the commit unit and a commit: never sent `SIGINT`, only
    /// waited for.
    interruptible: bool,
    /// The base commit's: how long after its `SIGINT` it gets `SIGKILL`.
    kill_after: Option<Duration>,
    /// When it was sent `SIGINT`, the first time.
    interrupted_at: Option<Instant>,
    /// Whether it was sent `SIGKILL`.
    killed: bool,
}

/// How long the base commit's pacman has to end after its `SIGINT`
/// ([`RunningMutation`]): it stops between two packages, and a hook gets
/// what is left.
pub const BASE_KILL_AFTER: Duration = Duration::from_secs(10);

impl RunningMutation {
    /// `mutation` from `path`; with `base`, the base commit's, from the
    /// thread that made its namespaces and waits for its end
    /// ([`BaseRun`]).
    fn start(path: &Path, mutation: &Mutation, base: Option<BaseRun>) -> Result<Self, ExecError> {
        let stdin = match mutation.stdin {
            MutationStdin::Null => Stdio::null(),
            MutationStdin::Pipe => Stdio::piped(),
        };
        let kill_after = base.as_ref().map(|_| BASE_KILL_AFTER);
        let spawned = spawn_mounted(
            path,
            Program::Pacman,
            mutation.argv.args(),
            stdin,
            None,
            false,
            false,
            base,
            None,
            &[],
        )?;
        let mut started = Self::started(spawned, mutation.interruptible)?;
        started.kill_after = kill_after;
        Ok(started)
    }

    fn start_unit(path: &Path, unit: &CommitUnit) -> Result<Self, ExecError> {
        // Not tied to the helper ([`ParentDeath`]): a commit is past its
        // point of no return, and its unit outlives a helper that dies.
        let spawned = spawn(
            path,
            Program::SystemdRun,
            unit.args(),
            Stdio::null(),
            None,
            true,
            false,
        )?;
        Self::started(spawned, false)
    }

    fn started(spawned: Spawned, interruptible: bool) -> Result<Self, ExecError> {
        let io_error = |errno: Errno| ExecError::Io(io::Error::from(errno).kind());
        fcntl_setfl(&spawned.stdout, OFlags::NONBLOCK).map_err(io_error)?;
        fcntl_setfl(&spawned.stderr, OFlags::NONBLOCK).map_err(io_error)?;
        Ok(Self {
            running: spawned.running,
            stdin: spawned.stdin,
            stdout: Some(spawned.stdout),
            stderr: Some(spawned.stderr),
            exited: false,
            relay: Relay::default(),
            interruptible,
            kill_after: None,
            interrupted_at: None,
            killed: false,
        })
    }

    /// A copy of the child's pidfd: what the base commit's thread waits on.
    fn pidfd_copy(&self) -> io::Result<OwnedFd> {
        rustix::io::fcntl_dupfd_cloexec(&self.running.pidfd, 0).map_err(io::Error::from)
    }

    /// The base commit's `SIGKILL`, when it is due and not sent yet.
    fn kill_due(&self) -> Option<Instant> {
        let at = self.interrupted_at? + self.kill_after?;
        (!self.exited && !self.killed).then_some(at)
    }

    /// Lowers [`BASE_KILL_AFTER`], so a test sees the `SIGKILL` soon.
    #[cfg(test)]
    pub(crate) fn with_kill_after(mut self, after: Duration) -> Self {
        if self.kill_after.is_some() {
            self.kill_after = Some(after);
        }
        self
    }

    /// The child's pid, for a log line and the tests.
    pub fn pid(&self) -> u32 {
        self.running.child.id()
    }

    /// The writing end of the child's stdin, once: [`MutationStdin::Pipe`]
    /// only. Dropping it closes the child's stdin.
    pub fn take_stdin(&mut self) -> Option<OwnedFd> {
        self.stdin.take()
    }

    /// Sends `SIGINT` through the pidfd, unless the child already exited
    /// or is the commit unit or a commit, which are never interrupted. The
    /// base commit's `SIGKILL` is due [`BASE_KILL_AFTER`] after the first.
    pub fn interrupt(&mut self) -> io::Result<()> {
        if self.exited || self.running.reaped || !self.interruptible {
            return Ok(());
        }
        if self.interrupted_at.is_none() {
            self.interrupted_at = Some(Instant::now());
        }
        pidfd_send_signal(&self.running.pidfd, Signal::INT).map_err(io::Error::from)
    }

    /// Waits for the next event: output, one of `watch` ready, `deadline`
    /// passed, or the end. One `poll` on the pidfd, both pipes and `watch`,
    /// with no timeout but the caller's; `watch` is looked at first, so a
    /// flood of output never hides a cancellation.
    pub fn next(
        &mut self,
        watch: &[BorrowedFd<'_>],
        deadline: Option<Instant>,
    ) -> Result<MutationEvent, ExecError> {
        let io_error = |errno: Errno| ExecError::Io(io::Error::from(errno).kind());
        loop {
            if self.exited && self.stdout.is_none() && self.stderr.is_none() {
                let status = self
                    .running
                    .child
                    .wait()
                    .map_err(|why| ExecError::Io(why.kind()))?;
                self.running.reaped = true;
                return Ok(MutationEvent::Finished {
                    status: exit_kind(status),
                    relayed: self.relay.finish(),
                });
            }
            let now = Instant::now();
            // The base commit's escalation, before the caller's deadline:
            // it never waits on one.
            if self.kill_due().is_some_and(|at| now >= at) {
                let _ = pidfd_send_signal(&self.running.pidfd, Signal::KILL);
                self.killed = true;
            }
            let wait = match deadline {
                Some(deadline) if now >= deadline => return Ok(MutationEvent::Deadline),
                deadline => [deadline, self.kill_due()]
                    .into_iter()
                    .flatten()
                    .min()
                    .map(|until| time_left(until, now)),
            };
            let mut fds: Vec<PollFd<'_>> = watch
                .iter()
                .map(|fd| PollFd::from_borrowed_fd(*fd, PollFlags::IN))
                .collect();
            let mut which: Vec<Option<Stream>> = Vec::with_capacity(3);
            if !self.exited {
                which.push(None);
                fds.push(PollFd::new(&self.running.pidfd, PollFlags::IN));
            }
            if let Some(fd) = &self.stdout {
                which.push(Some(Stream::Stdout));
                fds.push(PollFd::new(fd, PollFlags::IN));
            }
            if let Some(fd) = &self.stderr {
                which.push(Some(Stream::Stderr));
                fds.push(PollFd::new(fd, PollFlags::IN));
            }
            match poll(&mut fds, wait.as_ref()) {
                Ok(_) => {}
                Err(Errno::INTR) => continue,
                Err(errno) => return Err(io_error(errno)),
            }
            if let Some(index) = fds[..watch.len()]
                .iter()
                .position(|fd| !fd.revents().is_empty())
            {
                return Ok(MutationEvent::Ready(index));
            }
            let ready: Vec<Option<Stream>> = which
                .into_iter()
                .zip(&fds[watch.len()..])
                .filter(|(_, fd)| !fd.revents().is_empty())
                .map(|(which, _)| which)
                .collect();
            drop(fds);
            for which in ready {
                match which {
                    None => self.exited = true,
                    Some(stream) => {
                        if let Some(bytes) = self.read(stream)? {
                            let relayed = self.relay.push(stream, &bytes);
                            return Ok(MutationEvent::Output {
                                stream,
                                bytes,
                                relayed,
                            });
                        }
                    }
                }
            }
        }
    }

    /// One read of `stream`: its bytes, or `None` at its end or when there
    /// was nothing after all.
    fn read(&mut self, stream: Stream) -> Result<Option<Vec<u8>>, ExecError> {
        let slot = match stream {
            Stream::Stdout => &mut self.stdout,
            Stream::Stderr => &mut self.stderr,
        };
        let Some(fd) = slot else {
            return Ok(None);
        };
        let mut chunk = [0u8; READ_CHUNK];
        loop {
            match rustix::io::read(&*fd, &mut chunk) {
                Ok(0) => {
                    *slot = None;
                    return Ok(None);
                }
                Ok(n) => return Ok(Some(chunk[..n].to_vec())),
                Err(Errno::AGAIN) => return Ok(None),
                Err(Errno::INTR) => {}
                Err(errno) => return Err(ExecError::Io(io::Error::from(errno).kind())),
            }
        }
    }

    /// Lowers the relay's bounds, so a test reaches them with little output.
    #[cfg(test)]
    fn with_relay_caps(mut self, line_max: usize, total_max: u64) -> Self {
        self.relay = Relay::with_caps(line_max, total_max);
        self
    }
}

impl std::fmt::Debug for RunningMutation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RunningMutation")
            .field("pid", &self.running.child.id())
            .field("exited", &self.exited)
            .finish_non_exhaustive()
    }
}

impl Drop for RunningMutation {
    fn drop(&mut self) {
        // Interrupted as pacman is interrupted, never killed, then reaped
        // (`Running`'s own drop then has nothing left to do). The commit
        // unit and a commit are only waited for.
        if !self.running.reaped {
            self.stdin = None;
            if !self.exited && self.kill_after.is_some() {
                // The base commit: killed, its base deleted next.
                let _ = pidfd_send_signal(&self.running.pidfd, Signal::KILL);
            } else if !self.exited && self.interruptible {
                let _ = pidfd_send_signal(&self.running.pidfd, Signal::INT);
            }
            self.stdout = None;
            self.stderr = None;
            let _ = self.running.child.wait();
            self.running.reaped = true;
        }
    }
}

// The root helper, through pkexec.
//
// [`start_helper`] is the app's one way to root (`docs/privileged-helper.md`
// sections 2 and 3):
//
// - **A closed argv.** `[/usr/bin/pkexec, entry point]`, the entry point one
//   of [`RUNNER_FAMILIES`]' or [`AUR_RUNNER_FAMILIES`]', rebuilt here from
//   those tables and the constant,
//   whatever the [`Launch`] holds, which is checked again: anything else is
//   refused before anything starts. No shell, and nothing of a package or
//   the catalog: the request goes on stdin.
// - **A whitelisted environment.** `LC_ALL=C` and `PATH=/usr/bin`, and for a
//   test stand-in its sandbox; a test build also hands the stand-in its own
//   inputs from the `Launch`, never from the app's environment.
// - **A session of its own** (`setsid`), with the signals reset
//   ([`reset_signals`]): no controlling terminal, so pkexec asks through the
//   session's agent only, and the `SIGINT` that interrupts it ends it.
// - **Never the real pkexec in a test build**, nor in a build whose helper is
//   not turned on ([`pkexec_turned_on`]).
// - **Bounded output.** stdout is cut into lines of at most
//   [`HELPER_LINE_MAX`] bytes, [`HELPER_STDOUT_MAX`] in all (each line's
//   queue slot counted too); past either, one [`HelperEvent::Broken`] and
//   the rest is read and dropped. stderr is relayed cleaned,
//   [`HELPER_STDERR_KEPT`] bytes at most, the rest read and dropped.
// - **One wait, `poll`** ([`HelperProcess::poll_ready`]): the pidfd, both
//   pipes, and the caller's descriptors (its cancel, an answer) or
//   stdin's room; no
//   `try_wait`, no timer. A write that waits for room on stdin reads the
//   helper meanwhile, so neither side blocks on a full pipe the other
//   does not read.
// - **`SIGINT` only before the helper's `hello`**, while pkexec still waits
//   for the password ([`HelperProcess::interrupt`]); after it, the app can
//   only close stdin. Dropped, it closes stdin, interrupts a pending pkexec,
//   reads what is left and waits: never `SIGKILL`.

/// The entry points the store's runner starts. `maintain` (`unlock`) is
/// not shipped until that verb is written (`docs/privileged-helper.md`
/// section 4), and its path is refused here as any other that is not in
/// these tables.
pub const RUNNER_FAMILIES: [Family; 3] = [Family::Install, Family::Remove, Family::Update];

/// The AUR entry points (`build`, `install_aur`), which the store's AUR
/// runner starts the same way, with the same checks.
pub const AUR_RUNNER_FAMILIES: [Family; 2] = Family::AUR;

/// The most bytes [`HelperProcess::write_bytes`] sends in one call: a whole
/// recipe of an AUR `build` request, every node at its largest.
pub const HELPER_BYTES_MAX: u64 = MAX_NODES as u64 * RECIPE_NODE_MAX_BYTES;

/// The longest line the helper may print on stdout, its newline not
/// counted: an `outcome` of a full upgrade of 2,000 packages is about
/// 400 KiB.
pub const HELPER_LINE_MAX: usize = 1024 * 1024;

/// The most bytes read from the helper's stdout as lines, each line's
/// queue slot ([`LINE_SLOT`]) counted as bytes too.
pub const HELPER_STDOUT_MAX: u64 = RELAY_TOTAL_MAX;

/// What a stdout line costs beside its bytes: its slot in the queue. A
/// write that waits for room reads the helper into the queue meanwhile
/// ([`HelperProcess::write_line`]); counted, lines of a byte or two cannot
/// make that queue outgrow [`HELPER_STDOUT_MAX`].
const LINE_SLOT: u64 = std::mem::size_of::<HelperEvent>() as u64;

/// The most stderr text (pkexec's and the helper's) kept for Advanced; the
/// rest is read and dropped. It never decides anything.
pub const HELPER_STDERR_KEPT: u64 = 64 * 1024;

/// Whether a build that is not a test may start the real pkexec: only one
/// whose helper is turned on ([`PKEXEC_TURNED_ON`]), a debug one included.
/// A test build never gets here ([`helper_program`]).
fn pkexec_turned_on(turned_on: bool) -> Result<(), ExecError> {
    if turned_on {
        Ok(())
    } else {
        Err(ExecError::Refused(
            "this build does not start the root helper".to_string(),
        ))
    }
}

/// Whether this build, outside a test, starts the real pkexec: the
/// elevation's table with no override ([`crate::elevation::decide`]), so
/// every debug build, as the package, and a release build with the
/// `pkexec` feature alone ([`crate::elevation::RELEASE_PKEXEC`]). A test
/// build never starts it whatever this says ([`helper_program`]).
const PKEXEC_TURNED_ON: bool = matches!(
    crate::elevation::decide(
        false,
        cfg!(debug_assertions),
        cfg!(feature = "pkexec"),
        crate::elevation::Given::Nothing
    ),
    crate::elevation::Way::Pkexec
);

/// What [`HelperProcess::next`] has to say.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HelperEvent {
    /// One whole stdout line, its newline taken off: at most
    /// [`HELPER_LINE_MAX`] bytes, as printed (the protocol parses it).
    Line(Vec<u8>),
    /// One stderr line, cleaned ([`clean_line`]) and bounded ([`Relay`]).
    Stderr(String),
    /// stdout broke a bound: said once, then stdout is read and dropped to
    /// its end. The protocol is over.
    Broken(Broken),
    /// The caller's cancel descriptor (or one of those
    /// [`HelperProcess::next_watching`] watches) is readable. Nothing was
    /// done: the caller decides, and stops passing the descriptor once it
    /// acted.
    CancelRequested,
    /// The process ended and both pipes reached their end: the last event.
    Exited(ExitKind),
}

/// How the helper's stdout broke its bounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Broken {
    /// A line longer than [`HELPER_LINE_MAX`].
    LineTooLong,
    /// More than [`HELPER_STDOUT_MAX`] in all, its lines' slots counted.
    TooMuchOutput,
    /// stdout ended in the middle of a line.
    UnfinishedLine,
}

/// What [`HelperProcess::interrupt`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Interrupt {
    /// `SIGINT` reached pkexec while it waited for the password.
    Sent,
    /// No signal: pkexec is root already (`EPERM`), or the helper said
    /// `hello`. Closing stdin is what is left.
    TooLate,
    /// The process is gone already.
    Gone,
}

/// `pidfd_send_signal`'s answer as an [`Interrupt`]. `EPERM` is the kernel
/// refusing a signal to a process that became root: the app can never
/// signal the root helper.
pub fn interrupt_verdict(sent: Result<(), Errno>) -> Interrupt {
    match sent {
        Ok(()) => Interrupt::Sent,
        Err(Errno::PERM) => Interrupt::TooLate,
        Err(Errno::SRCH) => Interrupt::Gone,
        Err(_) => Interrupt::TooLate,
    }
}

/// What [`HelperProcess::write_line`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Written {
    Sent,
    /// The helper is gone, or stdin was closed: the reading goes on to the
    /// end.
    Gone,
}

/// What one [`HelperProcess::poll_ready`] found ready: only descriptors it
/// watched.
#[derive(Debug, Clone, Copy, Default)]
struct Ready {
    /// One of the caller's descriptors is readable.
    watched: bool,
    /// The pidfd: the process ended.
    exited: bool,
    stdout: bool,
    stderr: bool,
}

/// Where the helper is: pkexec waiting for the password, or the helper
/// itself, which said `hello`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HelperState {
    Pending,
    Authorized,
}

/// The helper's stdout cut into lines, within its bounds: each line at
/// most `line_max` bytes, and its bytes and slots ([`LINE_SLOT`]) at most
/// `total_max` in all.
#[derive(Debug)]
struct StdoutLines {
    line_max: usize,
    total_max: u64,
    total: u64,
    partial: Vec<u8>,
    broken: bool,
}

impl StdoutLines {
    fn new(line_max: usize, total_max: u64) -> Self {
        Self {
            line_max,
            total_max,
            total: 0,
            partial: Vec::new(),
            broken: false,
        }
    }

    /// The events `bytes` completes, into `out`.
    fn push(&mut self, bytes: &[u8], out: &mut VecDeque<HelperEvent>) {
        if self.broken {
            return;
        }
        self.total += bytes.len() as u64;
        if self.total > self.total_max {
            return self.break_with(Broken::TooMuchOutput, out);
        }
        let mut rest = bytes;
        while let Some(end) = rest.iter().position(|&byte| byte == b'\n') {
            self.partial.extend_from_slice(&rest[..end]);
            if self.partial.len() > self.line_max {
                return self.break_with(Broken::LineTooLong, out);
            }
            self.total += LINE_SLOT;
            if self.total > self.total_max {
                return self.break_with(Broken::TooMuchOutput, out);
            }
            out.push_back(HelperEvent::Line(std::mem::take(&mut self.partial)));
            rest = &rest[end + 1..];
        }
        self.partial.extend_from_slice(rest);
        if self.partial.len() > self.line_max {
            self.break_with(Broken::LineTooLong, out);
        }
    }

    /// stdout's end: a line left unfinished breaks the protocol.
    fn finish(&mut self, out: &mut VecDeque<HelperEvent>) {
        if !self.broken && !self.partial.is_empty() {
            self.break_with(Broken::UnfinishedLine, out);
        }
    }

    fn break_with(&mut self, why: Broken, out: &mut VecDeque<HelperEvent>) {
        self.broken = true;
        self.partial = Vec::new();
        out.push_back(HelperEvent::Broken(why));
    }
}

/// A started run of the root helper ([`start_helper`]): pkexec first, then
/// the helper it becomes. The caller reads it with [`next`](Self::next)
/// until [`HelperEvent::Exited`].
pub struct HelperProcess {
    child: Child,
    pidfd: OwnedFd,
    stdin: Option<OwnedFd>,
    stdout: Option<OwnedFd>,
    stderr: Option<OwnedFd>,
    state: HelperState,
    /// The pidfd was readable: the process ended (not reaped yet).
    exited: bool,
    /// Reaped, and how it ended.
    status: Option<ExitKind>,
    lines: StdoutLines,
    stderr_relay: Relay,
    queue: VecDeque<HelperEvent>,
}

/// Starts `launch`: `/usr/bin/pkexec <entry point>` (or, in a debug or test
/// build, the stand-in the launch names), after checking it again. Refused,
/// nothing started: an argv that is not one program and one of
/// [`RUNNER_FAMILIES`]' entry points (`maintain`'s included), a program that is not
/// pkexec (or a stand-in that fails its check), and pkexec itself in a test
/// build or a build whose helper is not turned on.
pub fn start_helper(launch: &Launch) -> Result<HelperProcess, ExecError> {
    let family = runner_family(launch)?;
    let program = helper_program(launch)?;
    #[cfg_attr(not(any(test, debug_assertions)), allow(unused_mut))]
    let mut command = ChildCommand::new(program).arg(entry_point(family));
    #[cfg(any(test, debug_assertions))]
    if let Some((name, sandbox)) = launch.stand_in_env() {
        command = command.env(name, sandbox);
    }
    #[cfg(test)]
    for (name, value) in launch.fake_env() {
        command = command.env(name, value);
    }
    // A session of its own and its signals reset, then only 0, 1 and 2
    // reach pkexec and the helper.
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .new_session()
        .spawn()
        .map_err(|why| ExecError::Spawn(why.into()))?;
    let io_error = |errno: Errno| ExecError::Io(io::Error::from(errno).kind());
    let (Some(stdin), Some(stdout), Some(stderr)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        unreachable!("all three are piped");
    };
    let (stdin, stdout, stderr) = (
        OwnedFd::from(stdin),
        OwnedFd::from(stdout),
        OwnedFd::from(stderr),
    );
    // Not reaped yet, so the pid is still this child's.
    let pid = Pid::from_raw(child.id() as i32).expect("a child has a positive pid");
    let pidfd = match pidfd_open(pid, PidfdFlags::empty()) {
        Ok(pidfd) => pidfd,
        Err(errno) => {
            // pkexec still waits for the password: interrupted, then
            // waited for, as a drop does. Never killed.
            drop((stdin, stdout, stderr));
            let _ = kill_process(pid, Signal::INT);
            let _ = child.wait();
            return Err(io_error(errno));
        }
    };
    let nonblock = [&stdin, &stdout, &stderr]
        .into_iter()
        .try_for_each(|fd| fcntl_setfl(fd, OFlags::NONBLOCK));
    if let Err(errno) = nonblock {
        drop((stdin, stdout, stderr));
        let _ = pidfd_send_signal(&pidfd, Signal::INT);
        let _ = child.wait();
        return Err(io_error(errno));
    }
    Ok(HelperProcess {
        child,
        pidfd,
        stdin: Some(stdin),
        stdout: Some(stdout),
        stderr: Some(stderr),
        state: HelperState::Pending,
        exited: false,
        status: None,
        lines: StdoutLines::new(HELPER_LINE_MAX, HELPER_STDOUT_MAX),
        stderr_relay: Relay::with_caps(RELAY_LINE_MAX, HELPER_STDERR_KEPT),
        queue: VecDeque::new(),
    })
}

/// The family whose entry point `launch` names, its argv exactly
/// `[program, entry point]`.
fn runner_family(launch: &Launch) -> Result<Family, ExecError> {
    let refuse = |why: String| Err(ExecError::Refused(why));
    let [_, entry] = launch.argv() else {
        return refuse("the root helper's argv is pkexec and one entry point".to_string());
    };
    if let Some(family) = RUNNER_FAMILIES
        .into_iter()
        .chain(AUR_RUNNER_FAMILIES)
        .find(|family| entry.as_os_str() == entry_point(*family).as_os_str())
    {
        return Ok(family);
    }
    refuse(format!("not an entry point the store runs: {entry:?}"))
}

/// The program to start for `launch`: [`PKEXEC`] by its constant in a
/// build that is not a test and whose helper is turned on
/// ([`pkexec_turned_on`]), or (debug and test builds) the launch's stand-in
/// once it passes its check again. A stand-in that cannot be used refuses:
/// it never falls back to pkexec. A test build refuses pkexec whatever else:
/// the code that may start it is not compiled into one.
fn helper_program(launch: &Launch) -> Result<PathBuf, ExecError> {
    let program = Path::new(&launch.argv()[0]);
    #[cfg(any(test, debug_assertions))]
    if launch.stand_in_env().is_some() {
        crate::elevation::check_stand_in(program).map_err(|why| {
            ExecError::Refused(format!("pkexec's stand-in {}: {why}", program.display()))
        })?;
        return Ok(program.to_owned());
    }
    if program != Path::new(PKEXEC) {
        return Err(ExecError::Refused(format!(
            "not pkexec: {}",
            program.display()
        )));
    }
    #[cfg(test)]
    let allowed: Result<(), ExecError> = Err(ExecError::Refused(
        "a test never starts the real pkexec".to_string(),
    ));
    #[cfg(not(test))]
    let allowed = pkexec_turned_on(PKEXEC_TURNED_ON);
    allowed?;
    Ok(PathBuf::from(PKEXEC))
}

/// The child's hook before `exec`: its signals reset ([`reset_signals`]),
/// then a session of its own, with no controlling terminal.
fn new_session() -> io::Result<()> {
    reset_signals()?;
    rustix::process::setsid().map(drop).map_err(io::Error::from)
}

impl HelperProcess {
    /// The process's pid (pkexec's, then the helper's), for the fake-pkexec
    /// tests, which run in debug builds only.
    #[cfg(all(test, debug_assertions))]
    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    /// The helper said `hello`: pkexec is gone, and [`interrupt`](Self::interrupt)
    /// sends nothing from now on.
    pub fn authorized(&mut self) {
        self.state = HelperState::Authorized;
    }

    /// While pkexec waits for the password, sends it `SIGINT` through the
    /// pidfd. After the helper's `hello`, nothing is sent: [`Interrupt::TooLate`].
    pub fn interrupt(&mut self) -> Interrupt {
        match self.state {
            HelperState::Authorized => Interrupt::TooLate,
            HelperState::Pending if self.exited || self.status.is_some() => Interrupt::Gone,
            HelperState::Pending => interrupt_verdict(pidfd_send_signal(&self.pidfd, Signal::INT)),
        }
    }

    /// Writes one line (its newline included, and no other) to the helper's
    /// stdin, waiting with `poll` while the pipe is full and the process
    /// lives. The process gone (`EPIPE`, or it ended) or stdin closed is
    /// [`Written::Gone`].
    ///
    /// While it waits, the helper's stdout and stderr are read into the
    /// queue, within the same bounds as [`next`](Self::next), which gives
    /// them afterwards, in order: a helper writing to a full pipe while this
    /// writes to a full stdin would otherwise wait for it forever. No cancel
    /// descriptor: the wait ends when stdin has room, the process ends or
    /// stdin's reader is gone.
    pub fn write_line(&mut self, line: &[u8]) -> Result<Written, ExecError> {
        let one_line = line
            .split_last()
            .is_some_and(|(last, rest)| *last == b'\n' && !rest.contains(&b'\n'));
        if !one_line {
            return Err(ExecError::Refused(
                "one line at a time, ending with its newline".to_string(),
            ));
        }
        self.write_all(line)
    }

    /// Writes `bytes` as they are (no line, no newline asked for) to the
    /// helper's stdin, as [`write_line`](Self::write_line) does: the
    /// recipe's files that follow an AUR `build` request. More than
    /// [`HELPER_BYTES_MAX`] is refused before anything is written.
    pub fn write_bytes(&mut self, bytes: &[u8]) -> Result<Written, ExecError> {
        if bytes.len() as u64 > HELPER_BYTES_MAX {
            return Err(ExecError::Refused(format!(
                "{} bytes, more than a recipe holds ({HELPER_BYTES_MAX})",
                bytes.len()
            )));
        }
        self.write_all(bytes)
    }

    /// [`write_line`](Self::write_line)'s and [`write_bytes`](Self::write_bytes)'
    /// one loop: every byte written, the helper read meanwhile.
    fn write_all(&mut self, bytes: &[u8]) -> Result<Written, ExecError> {
        let io_error = |errno: Errno| ExecError::Io(io::Error::from(errno).kind());
        let mut left = bytes;
        loop {
            let Some(stdin) = &self.stdin else {
                return Ok(Written::Gone);
            };
            match rustix::io::write(stdin, left) {
                Ok(n) => {
                    left = &left[n..];
                    if left.is_empty() {
                        return Ok(Written::Sent);
                    }
                }
                Err(Errno::INTR) => {}
                Err(Errno::PIPE) => {
                    self.stdin = None;
                    return Ok(Written::Gone);
                }
                Err(Errno::AGAIN) => {
                    if self.exited {
                        return Ok(Written::Gone);
                    }
                    match self.poll_ready(&[], true) {
                        // What the helper said meanwhile, queued.
                        Ok(ready) => self.take(ready)?,
                        Err(Errno::INTR) => {}
                        Err(errno) => return Err(io_error(errno)),
                    }
                }
                Err(errno) => return Err(io_error(errno)),
            }
        }
    }

    /// Closes the helper's stdin: before `confirm`, the helper reads it as a
    /// cancellation.
    pub fn close_stdin(&mut self) {
        self.stdin = None;
    }

    /// Waits for the next event: one `poll` on `cancel` (looked at first),
    /// the pidfd and both pipes, with no timeout. [`HelperEvent::Exited`]
    /// comes once, after both pipes ended; asked again, this refuses.
    pub fn next(&mut self, cancel: Option<BorrowedFd<'_>>) -> Result<HelperEvent, ExecError> {
        self.next_watching(cancel.as_slice())
    }

    /// [`next`](Self::next), watching each of `watch` as the cancel
    /// descriptor: [`HelperEvent::CancelRequested`] says one of them is
    /// readable, and the caller looks which. The AUR runner reads the
    /// helper this way while the person answers its question.
    pub fn next_watching(&mut self, watch: &[BorrowedFd<'_>]) -> Result<HelperEvent, ExecError> {
        let io_error = |errno: Errno| ExecError::Io(io::Error::from(errno).kind());
        loop {
            if let Some(event) = self.queue.pop_front() {
                return Ok(event);
            }
            if self.status.is_some() {
                return Err(ExecError::Refused(
                    "the helper's end was already reported".to_string(),
                ));
            }
            if self.exited && self.stdout.is_none() && self.stderr.is_none() {
                let status = self.child.wait().map_err(|why| ExecError::Io(why.kind()))?;
                let status = exit_kind(status);
                self.status = Some(status);
                return Ok(HelperEvent::Exited(status));
            }
            let ready = match self.poll_ready(watch, false) {
                Ok(ready) => ready,
                Err(Errno::INTR) => continue,
                Err(errno) => return Err(io_error(errno)),
            };
            if ready.watched {
                return Ok(HelperEvent::CancelRequested);
            }
            self.take(ready)?;
        }
    }

    /// One `poll`, with no timeout, on what is still there to watch:
    /// each of `watch`, stdin for room when `stdin` asks and it is open
    /// (its caller writes again whatever woke it), the pidfd until the
    /// process ended, and each pipe until its end. What is ready; `EINTR` is
    /// the caller's. [`next`](Self::next),
    /// [`write_line`](Self::write_line) and [`drain`](Self::drain) all wait
    /// here.
    fn poll_ready(&self, watch: &[BorrowedFd<'_>], stdin: bool) -> Result<Ready, Errno> {
        fn add<'a>(fds: &mut Vec<PollFd<'a>>, fd: BorrowedFd<'a>, flags: PollFlags) -> usize {
            fds.push(PollFd::from_borrowed_fd(fd, flags));
            fds.len() - 1
        }
        let mut fds: Vec<PollFd<'_>> = Vec::with_capacity(5);
        for fd in watch {
            add(&mut fds, *fd, PollFlags::IN);
        }
        if let (true, Some(fd)) = (stdin, &self.stdin) {
            add(&mut fds, fd.as_fd(), PollFlags::OUT);
        }
        let at_pidfd = (!self.exited).then(|| add(&mut fds, self.pidfd.as_fd(), PollFlags::IN));
        let at_stdout = self
            .stdout
            .as_ref()
            .map(|fd| add(&mut fds, fd.as_fd(), PollFlags::IN));
        let at_stderr = self
            .stderr
            .as_ref()
            .map(|fd| add(&mut fds, fd.as_fd(), PollFlags::IN));
        poll(&mut fds, None)?;
        let ready = |at: Option<usize>| at.is_some_and(|at| !fds[at].revents().is_empty());
        Ok(Ready {
            watched: fds[..watch.len()].iter().any(|fd| !fd.revents().is_empty()),
            exited: ready(at_pidfd),
            stdout: ready(at_stdout),
            stderr: ready(at_stderr),
        })
    }

    /// What `ready` says, taken: the process's end, then one read of each
    /// ready pipe into the queue, within its bounds ([`read`](Self::read)).
    fn take(&mut self, ready: Ready) -> Result<(), ExecError> {
        if ready.exited {
            self.exited = true;
        }
        if ready.stdout {
            self.read(Stream::Stdout)?;
        }
        if ready.stderr {
            self.read(Stream::Stderr)?;
        }
        Ok(())
    }

    /// What `ready` says, dropped: the process's end, then one read of each
    /// ready pipe, its bytes thrown away; a pipe's end closes it.
    fn discard(&mut self, ready: Ready) -> Result<(), Errno> {
        if ready.exited {
            self.exited = true;
        }
        let mut chunk = [0u8; READ_CHUNK];
        for (ready, slot) in [
            (ready.stdout, &mut self.stdout),
            (ready.stderr, &mut self.stderr),
        ] {
            if let (true, Some(fd)) = (ready, &*slot) {
                match rustix::io::read(fd, &mut chunk) {
                    Ok(0) => *slot = None,
                    Ok(_) | Err(Errno::AGAIN | Errno::INTR) => {}
                    Err(errno) => return Err(errno),
                }
            }
        }
        Ok(())
    }

    /// One read of `stream`, into the queue: its lines, or its end.
    fn read(&mut self, stream: Stream) -> Result<(), ExecError> {
        let slot = match stream {
            Stream::Stdout => &mut self.stdout,
            Stream::Stderr => &mut self.stderr,
        };
        let Some(fd) = slot else {
            return Ok(());
        };
        let mut chunk = [0u8; READ_CHUNK];
        let n = loop {
            match rustix::io::read(&*fd, &mut chunk) {
                Ok(n) => break n,
                Err(Errno::AGAIN) => return Ok(()),
                Err(Errno::INTR) => {}
                Err(errno) => return Err(ExecError::Io(io::Error::from(errno).kind())),
            }
        };
        if n == 0 {
            *slot = None;
        }
        let bytes = &chunk[..n];
        match stream {
            Stream::Stdout if n == 0 => self.lines.finish(&mut self.queue),
            Stream::Stdout => self.lines.push(bytes, &mut self.queue),
            Stream::Stderr => {
                // Past its bound the relay keeps nothing: the rest is read
                // and dropped.
                let relayed = if n == 0 {
                    self.stderr_relay.finish()
                } else {
                    self.stderr_relay.push(Stream::Stderr, bytes)
                };
                for line in relayed {
                    if let Relayed::Line { text, .. } = line {
                        self.queue.push_back(HelperEvent::Stderr(text));
                    }
                }
            }
        }
        Ok(())
    }

    /// What a drop does, and how the process ended: stdin closed, `SIGINT`
    /// while pkexec still waits for the password, then what is left of its
    /// output read and dropped until it ends, and the wait. Never a kill and
    /// never a timer: during the commit this waits for the commit's end.
    pub fn end(mut self) -> Result<ExitKind, ExecError> {
        self.close_and_wait()
    }

    fn close_and_wait(&mut self) -> Result<ExitKind, ExecError> {
        if let Some(status) = self.status {
            return Ok(status);
        }
        self.stdin = None;
        if self.state == HelperState::Pending && !self.exited {
            // `EPERM` (pkexec is root already) leaves the closed stdin.
            let _ = pidfd_send_signal(&self.pidfd, Signal::INT);
        }
        let drained = self.drain();
        // On a failed `poll`, the pipes are closed instead: the wait must not
        // hang on a full pipe.
        if drained.is_err() {
            self.stdout = None;
            self.stderr = None;
        }
        let status = self.child.wait().map_err(|why| ExecError::Io(why.kind()))?;
        let status = exit_kind(status);
        self.status = Some(status);
        drained.map(|()| status)
    }

    /// Reads both pipes to their end, dropping what they say, and sees the
    /// process end.
    fn drain(&mut self) -> Result<(), ExecError> {
        let io_error = |errno: Errno| ExecError::Io(io::Error::from(errno).kind());
        while !(self.exited && self.stdout.is_none() && self.stderr.is_none()) {
            match self.poll_ready(&[], false) {
                Ok(ready) => self.discard(ready).map_err(io_error)?,
                Err(Errno::INTR) => {}
                Err(errno) => return Err(io_error(errno)),
            }
        }
        Ok(())
    }

    /// Lowers the bounds, so a test reaches them with little output.
    #[cfg(all(test, debug_assertions))]
    fn with_caps(mut self, line_max: usize, total_max: u64, stderr_kept: u64) -> Self {
        self.lines = StdoutLines::new(line_max, total_max);
        self.stderr_relay = Relay::with_caps(RELAY_LINE_MAX, stderr_kept);
        self
    }
}

impl std::fmt::Debug for HelperProcess {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HelperProcess")
            .field("pid", &self.child.id())
            .field("state", &self.state)
            .field("exited", &self.exited)
            .finish_non_exhaustive()
    }
}

impl Drop for HelperProcess {
    fn drop(&mut self) {
        // Closed, interrupted while pending, read to the end and waited
        // for; never killed.
        let _ = self.close_and_wait();
    }
}

/// The private bus daemon of a test, killed and reaped when dropped.
#[cfg(test)]
pub struct TestDaemon {
    running: Running,
    /// Kept open, so the daemon never writes into a closed pipe.
    _stdout: OwnedFd,
    address: String,
}

#[cfg(test)]
impl TestDaemon {
    /// The address the daemon printed once it listened.
    pub fn address(&self) -> &str {
        &self.address
    }

    pub fn pid(&self) -> u32 {
        self.running.child.id()
    }
}

/// The longest address line a test daemon may print.
#[cfg(test)]
const ADDRESS_MAX: usize = 4096;

/// Starts [`Program::TestDbusDaemon`] on `config` (a test's own
/// configuration, which names no service folder, so nothing can be
/// activated on it) with the cleared environment of every call, and waits
/// at most `ready_within` for the address it prints once it listens. Test
/// builds only: its one argument that is not a literal is that path.
#[cfg(test)]
pub fn start_test_dbus_daemon(
    config: &std::path::Path,
    ready_within: Duration,
) -> io::Result<TestDaemon> {
    let mut config_arg = std::ffi::OsString::from("--config-file=");
    config_arg.push(config);
    let mut child = ChildCommand::new(Program::TestDbusDaemon.path())
        .args(["--nofork", "--nopidfile", "--print-address=1"])
        .arg(config_arg)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let stdout = child.stdout.take();
    let pid = Pid::from_raw(child.id() as i32).expect("a child has a positive pid");
    let pidfd = match pidfd_open(pid, PidfdFlags::empty()) {
        Ok(pidfd) => pidfd,
        Err(errno) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(errno.into());
        }
    };
    let running = Running {
        child,
        pidfd,
        reaped: false,
        kill_group: false,
    };
    let stdout: OwnedFd = stdout
        .ok_or_else(|| io::Error::from(io::ErrorKind::BrokenPipe))?
        .into();
    fcntl_setfl(&stdout, OFlags::NONBLOCK)?;
    let deadline = Instant::now() + ready_within;
    let mut line = Vec::new();
    let mut chunk = [0u8; 512];
    loop {
        if let Some(end) = line.iter().position(|&byte| byte == b'\n') {
            line.truncate(end);
            break;
        }
        if line.len() > ADDRESS_MAX {
            return Err(io::Error::other("the test bus printed no address line"));
        }
        let now = Instant::now();
        if now >= deadline {
            return Err(io::ErrorKind::TimedOut.into());
        }
        let left = deadline - now;
        let wait = Timespec {
            tv_sec: left.as_secs() as _,
            tv_nsec: left.subsec_nanos() as _,
        };
        match poll(&mut [PollFd::new(&stdout, PollFlags::IN)], Some(&wait)) {
            Ok(_) | Err(Errno::INTR) => {}
            Err(errno) => return Err(errno.into()),
        }
        match rustix::io::read(&stdout, &mut chunk) {
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(n) => line.extend_from_slice(&chunk[..n]),
            Err(Errno::AGAIN | Errno::INTR) => {}
            Err(errno) => return Err(errno.into()),
        }
    }
    let address = String::from_utf8(line).map_err(io::Error::other)?;
    Ok(TestDaemon {
        running,
        _stdout: stdout,
        address,
    })
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::os::fd::AsRawFd;
    use std::os::unix::process::CommandExt;
    use std::path::Path;
    use std::process::Command;

    use rustix::io::{fcntl_dupfd_cloexec, fcntl_setfd, FdFlags};

    use super::*;
    use crate::test_support::child;

    /// The real runner on `call`'s own program.
    fn run_call(call: &Call, on_spawn: impl FnOnce(u32)) -> Result<Output, ExecError> {
        run_real(Path::new(call.program.path()), call, None, on_spawn)
    }

    const SHORT: Limits = Limits {
        timeout: Duration::from_secs(5),
        stdout_max: 16 * 1024,
        stderr_max: 4 * 1024,
    };

    fn call(program: Program, args: &'static [&'static str], limits: Limits) -> Call {
        Call {
            program,
            args,
            class: CallClass::LocalRead,
            limits,
        }
    }

    /// The process is gone: no entry in `/proc`, not even a zombie.
    fn is_reaped(pid: u32) -> bool {
        !Path::new(&format!("/proc/{pid}")).exists()
    }

    /// `SIGINT`, `SIGQUIT`, `SIGHUP` and `SIGTERM` as bits of a `/proc`
    /// signal mask (bit `n - 1` for signal `n`): what
    /// [`run_with_signals_ignored`]'s child starts with ignored, and what
    /// none of the store's children may have ignored.
    const STARTED_IGNORED: u64 = 1 << (libc::SIGINT - 1)
        | 1 << (libc::SIGQUIT - 1)
        | 1 << (libc::SIGHUP - 1)
        | 1 << (libc::SIGTERM - 1);

    /// The one of [`STARTED_IGNORED`] bash ignores for itself whatever it
    /// was started with, `SIGQUIT` (its children get the action it started
    /// with): a stand-in, a bash script, is checked without it.
    const BASH_IGNORES: u64 = 1 << (libc::SIGQUIT - 1);

    /// Set in [`run_with_signals_ignored`]'s child.
    const SIGNALS_IGNORED_VAR: &str = "HYPRNUX_STORE_TEST_SIGNALS_IGNORED";

    /// How long that child may run: a bound on a broken test (a child
    /// deaf to `SIGINT` waits for ever), never part of what is tested.
    const SIGNALS_IGNORED_DEADLINE: Timespec = Timespec {
        tv_sec: 120,
        tv_nsec: 0,
    };

    /// The signals `pid` ignores: the `SigIgn` mask of its `/proc` status.
    fn ignored_signals(pid: u32) -> u64 {
        let status = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap();
        let mask = status
            .lines()
            .find_map(|line| line.strip_prefix("SigIgn:"))
            .unwrap()
            .trim();
        u64::from_str_radix(mask, 16).unwrap()
    }

    /// The first step of a test [`run_with_signals_ignored`] runs: this
    /// process is its child, started with [`STARTED_IGNORED`] ignored, or
    /// the test fails here (run any other way, it would prove nothing).
    fn assert_started_with_signals_ignored() {
        assert!(
            std::env::var_os(SIGNALS_IGNORED_VAR).is_some(),
            "run only by run_with_signals_ignored, which starts it with \
             SIGINT, SIGQUIT, SIGHUP and SIGTERM ignored: run its caller"
        );
        assert_eq!(
            ignored_signals(std::process::id()) & STARTED_IGNORED,
            STARTED_IGNORED,
            "the child did not start with its signals ignored"
        );
    }

    /// The store's own signals are as it was started with: the reset is
    /// the child's alone.
    fn own_signals_untouched() {
        assert_eq!(
            ignored_signals(std::process::id()) & STARTED_IGNORED,
            STARTED_IGNORED,
            "the store changed its own signals"
        );
    }

    /// Runs `test`, an ignored test (`--ignored`: a plain run lists it as
    /// ignored), alone in a child of this test binary started with
    /// [`STARTED_IGNORED`] ignored, as `nohup` or a background job of a
    /// non-interactive shell starts the store (`env --ignore-signal`; this
    /// process keeps its own signals), in a process group of its own that
    /// is killed past [`SIGNALS_IGNORED_DEADLINE`]. It must pass in time.
    #[allow(clippy::disallowed_methods)] // this test binary again
    fn run_with_signals_ignored(test: &str) {
        let child = Command::new("/usr/bin/env")
            .arg("--ignore-signal=INT,QUIT,HUP,TERM")
            .arg("--")
            .arg(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                test,
                "--nocapture",
                "--test-threads=1",
            ])
            .env(SIGNALS_IGNORED_VAR, "1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .spawn()
            .unwrap();
        let pid = Pid::from_child(&child);
        let pidfd = pidfd_open(pid, PidfdFlags::empty()).unwrap();
        let ended = poll(
            &mut [PollFd::new(&pidfd, PollFlags::IN)],
            Some(&SIGNALS_IGNORED_DEADLINE),
        )
        .unwrap();
        if ended == 0 {
            let _ = rustix::process::kill_process_group(pid, Signal::KILL);
        }
        let output = child.wait_with_output().unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(ended == 1, "the child is stuck: {text}");
        assert!(
            output.status.success() && text.contains("1 passed"),
            "{text}"
        );
    }

    #[test]
    #[should_panic(expected = "tests use a fixture Exec")]
    fn exec_real_panics_in_tests() {
        Exec::real();
    }

    #[test]
    fn refuse_spawns_nothing() {
        let exec = Exec::Refuse;
        assert_eq!(exec.kind(), ExecKind::Refuse);
        // A call the real runner would run happily.
        let echo = call(Program::TestEnv, &[], SHORT);
        assert!(matches!(exec.run(&echo), Err(ExecError::Refused(_))));
        let conf = call(Program::PacmanConf, &["--repo-list"], SHORT);
        assert!(matches!(exec.run(&conf), Err(ExecError::Refused(_))));
    }

    #[test]
    fn a_fixture_answers_only_its_exact_call() {
        let wanted = call(Program::PacmanConf, &["--repo-list"], SHORT);
        let exec = FixtureExec::new()
            .answering(
                wanted,
                FixtureAnswer::Output {
                    status: ExitKind::Code(0),
                    stdout: b"core\n".to_vec(),
                    stderr: Vec::new(),
                },
            )
            .into_exec();
        assert_eq!(exec.kind(), ExecKind::Fixture);
        assert_eq!(exec.run(&wanted).unwrap().stdout, b"core\n");
        // Another argv, and another program: refused, never run (`env` would
        // have printed something).
        for other in [
            call(Program::PacmanConf, &["--repo-list", "--verbose"], SHORT),
            call(Program::PacmanConf, &[], SHORT),
            call(Program::TestEnv, &["--repo-list"], SHORT),
        ] {
            match exec.run(&other) {
                Err(ExecError::Refused(why)) => assert!(why.starts_with("no fixture for ")),
                other => panic!("expected a refusal, got {other:?}"),
            }
        }
    }

    #[test]
    fn a_fixture_keeps_the_stdout_cap() {
        let tight = Limits {
            stdout_max: 8,
            ..SHORT
        };
        let wanted = call(Program::PacmanConf, &["--repo-list"], tight);
        let answer = |stdout: &[u8]| FixtureAnswer::Output {
            status: ExitKind::Code(0),
            stdout: stdout.to_vec(),
            stderr: Vec::new(),
        };
        let exec = FixtureExec::new().answering(wanted, answer(&[b'x'; 9]));
        assert_eq!(
            exec.run(&wanted),
            Err(ExecError::StdoutTooLarge(Program::PacmanConf))
        );
        // Exactly the cap is still an answer, as for the real runner.
        exec.set_answer(wanted, answer(&[b'x'; 8]));
        assert_eq!(exec.run(&wanted).unwrap().stdout, [b'x'; 8]);
    }

    #[test]
    fn a_fixture_cuts_and_marks_stderr() {
        let tight = Limits {
            stderr_max: 4,
            ..SHORT
        };
        let wanted = call(Program::PacmanConf, &["--repo-list"], tight);
        let answer = |stderr: &[u8]| FixtureAnswer::Output {
            status: ExitKind::Code(0),
            stdout: Vec::new(),
            stderr: stderr.to_vec(),
        };
        let exec = FixtureExec::new().answering(wanted, answer(b"abcdefgh"));
        let output = exec.run(&wanted).unwrap();
        assert_eq!(output.stderr, b"abcd");
        assert!(output.stderr_truncated);
        // Exactly the cap is kept whole and not marked.
        exec.set_answer(wanted, answer(b"abcd"));
        let output = exec.run(&wanted).unwrap();
        assert_eq!(output.stderr, b"abcd");
        assert!(!output.stderr_truncated);
    }

    #[test]
    fn the_real_runner_clears_the_environment() {
        let output = run_call(&call(Program::TestEnv, &[], SHORT), |_| {}).unwrap();
        assert_eq!(output.status, ExitKind::Code(0));
        let text = String::from_utf8(output.stdout).unwrap();
        let mut lines: Vec<&str> = text.lines().collect();
        lines.sort_unstable();
        assert_eq!(lines, ["LC_ALL=C", "PATH=/usr/bin"]);
        assert!(output.stderr.is_empty());
    }

    #[test]
    fn the_real_runner_kills_on_timeout() {
        let limits = Limits {
            timeout: Duration::from_millis(200),
            ..SHORT
        };
        let pid = Cell::new(0);
        let started = Instant::now();
        let result = run_call(&call(Program::TestSleep, &["30"], limits), |p| pid.set(p));
        assert_eq!(result, Err(ExecError::TimedOut(Program::TestSleep)));
        assert!(started.elapsed() < Duration::from_secs(2));
        assert_ne!(pid.get(), 0);
        assert!(is_reaped(pid.get()), "the killed child was reaped");
    }

    /// A checker run past its bound (here 200 ms, the seam of the real
    /// 120 s) ends `TimedOut`: its client killed and reaped, and what it
    /// printed before dropped with it.
    #[test]
    fn a_checker_past_its_bound_is_killed_and_keeps_nothing() {
        use crate::helper::aur::checker::{CheckerMode, CheckerUnit, CHECKER_LIMITS};
        use crate::test_support::Scratch;
        let scratch = Scratch::new("checker-overrun");
        let base = scratch.path();
        let stand_in = base.join("usr/bin/systemd-run");
        std::fs::create_dir_all(stand_in.parent().unwrap()).unwrap();
        let pid_file = base.join("pid");
        crate::test_support::write_executable(
            &stand_in,
            format!(
                "#!/bin/sh\necho $$ > '{}'\nprintf '{{\"partial\":'\nexec sleep 30\n",
                pid_file.display()
            )
            .as_bytes(),
            0o755,
        );
        let exec = Exec::stand_in(base);
        let id = "0123456789abcdef0123456789abcdef".parse().unwrap();
        let unit = CheckerUnit::new(&id, 0, CheckerMode::Srcinfo).unwrap();
        let stdin: OwnedFd = std::fs::File::open("/dev/null").unwrap().into();
        let limits = Limits {
            timeout: Duration::from_millis(200),
            ..CHECKER_LIMITS
        };
        let started = Instant::now();
        let result = exec.run_checker(&unit, stdin, limits);
        assert_eq!(result, Err(ExecError::TimedOut(Program::SystemdRun)));
        assert!(started.elapsed() < Duration::from_secs(2));
        let pid: u32 = std::fs::read_to_string(&pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert!(is_reaped(pid), "the killed client was reaped");
    }

    /// A run in a group of its own (each Flatpak run, [`Exec::flatpak`])
    /// is killed whole at its deadline: the grandchild its child started,
    /// as `systemd-inhibit` starts `flatpak update`, ends with it and does
    /// not go on alone.
    #[test]
    fn a_run_in_its_own_group_is_killed_whole_on_timeout() {
        let scratch = crate::test_support::Scratch::new("group-timeout");
        let pid_file = scratch.path().join("grandchild");
        let limits = Limits {
            timeout: Duration::from_millis(500),
            ..SHORT
        };
        let args: [&OsStr; 4] = [
            "-c".as_ref(),
            "/usr/bin/sleep 30 & echo $! > \"$1\"; wait".as_ref(),
            "sh".as_ref(),
            pid_file.as_os_str(),
        ];
        let pid = Cell::new(0);
        let result = run_bounded(
            Path::new("/usr/bin/sh"),
            Program::TestSleep,
            args,
            limits,
            None,
            true,
            |p| pid.set(p),
        );
        assert_eq!(result, Err(ExecError::TimedOut(Program::TestSleep)));
        assert!(is_reaped(pid.get()), "the killed child was reaped");
        assert!(
            crate::test_support::has_ended(&pid_file),
            "the grandchild was killed with its group"
        );
    }

    #[test]
    fn the_real_runner_caps_stdout() {
        let pid = Cell::new(0);
        let result = run_call(&call(Program::TestYes, &[], SHORT), |p| pid.set(p));
        assert_eq!(result, Err(ExecError::StdoutTooLarge(Program::TestYes)));
        assert!(is_reaped(pid.get()), "the killed child was reaped");
    }

    const FLOOD_STDERR: &[&str] = &["if=/dev/zero", "of=/dev/stderr", "bs=65536"];

    #[test]
    fn the_real_runner_caps_and_marks_stderr() {
        // 100 KiB on stderr, against a 4 KiB cap: the first 4 KiB are kept,
        // the rest read and dropped, and the call still succeeds.
        let output = run_call(
            &call(
                Program::TestDd,
                &["if=/dev/zero", "of=/dev/stderr", "bs=1024", "count=100"],
                SHORT,
            ),
            |_| {},
        )
        .unwrap();
        assert_eq!(output.status, ExitKind::Code(0));
        assert!(output.stdout.is_empty());
        assert_eq!(output.stderr.len(), SHORT.stderr_max);
        assert!(output.stderr_truncated);
        // Under the cap nothing is marked.
        let output = run_call(
            &call(
                Program::TestDd,
                &["if=/dev/zero", "of=/dev/stderr", "bs=16", "count=1"],
                SHORT,
            ),
            |_| {},
        )
        .unwrap();
        assert_eq!(&output.stderr[..16], &[0u8; 16]);
        assert!(!output.stderr_truncated);
    }

    /// An end-to-end guard: a stderr flood still ends at the deadline.
    /// `a_drain_that_never_runs_dry_returns` is the test that proves the
    /// drain bound.
    #[test]
    fn a_stderr_flood_cannot_outlast_the_timeout() {
        let limits = Limits {
            timeout: Duration::from_millis(300),
            ..SHORT
        };
        let pid = Cell::new(0);
        let started = Instant::now();
        let result = run_call(&call(Program::TestDd, FLOOD_STDERR, limits), |p| pid.set(p));
        assert_eq!(result, Err(ExecError::TimedOut(Program::TestDd)));
        assert!(started.elapsed() < Duration::from_secs(3));
        assert!(is_reaped(pid.get()), "the killed child was reaped");
    }

    /// A drain gives control back after a bounded read even when the pipe
    /// never runs dry: `/dev/zero` always has more, and never ends. Without
    /// the bound this call does not return.
    #[test]
    fn a_drain_that_never_runs_dry_returns() {
        let (done, finished) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let zero = std::fs::File::open("/dev/zero").unwrap();
            let mut pipe = Pipe {
                fd: Some(zero.into()),
                data: Vec::new(),
                keep: 100,
                truncated: false,
            };
            let result = pipe.drain(false);
            let _ = done.send((
                result.unwrap(),
                pipe.data.len(),
                pipe.truncated,
                pipe.is_open(),
            ));
        });
        let (overflow, kept, truncated, open) = finished
            .recv_timeout(Duration::from_secs(10))
            .expect("the drain returned");
        assert!(!overflow);
        assert_eq!(kept, 100);
        assert!(truncated);
        assert!(open, "the pipe is still there to be polled again");
    }

    #[test]
    fn the_real_runner_reports_a_missing_program() {
        let result = run_call(&call(Program::TestMissing, &[], SHORT), |_| {});
        assert_eq!(result, Err(ExecError::Missing(Program::TestMissing)));
    }

    /// A child tied to its parent checks, once its death signal is set, that
    /// its parent is still the process that read its pid before the fork.
    /// Here the child expects a process that has already ended, as if its
    /// parent had died in between: the start fails with `ESRCH` and the
    /// program never runs. Tied to this process, the same program runs.
    #[test]
    fn a_child_whose_parent_is_already_gone_never_runs() {
        let scratch = crate::test_support::Scratch::new("parent-gone");
        let ran = scratch.path().join("ran");
        let script = scratch.path().join("program");
        crate::test_support::write_executable(
            &script,
            format!("#!/bin/sh\nprintf ran > '{}'\n", ran.display()).as_bytes(),
            0o755,
        );
        let start = || {
            ChildCommand::new(&script)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .reset_signals()
        };
        // A process that ended and was reaped: no child's parent.
        let mut gone = start().spawn().unwrap();
        let gone_pid = Pid::from_raw(gone.id() as i32).unwrap();
        assert!(child::wait_within(&mut gone, child::WAIT, "the program").success());
        std::fs::remove_file(&ran).unwrap();

        let refused = start().die_with_parent_as(gone_pid).spawn();
        assert_eq!(
            refused.map(|_| ()).unwrap_err().raw_os_error(),
            Some(libc::ESRCH)
        );
        assert!(!ran.exists(), "the program ran with its parent gone");

        let mut tied = start().die_with_parent().spawn().unwrap();
        assert!(child::wait_within(&mut tied, child::WAIT, "the tied program").success());
        assert_eq!(std::fs::read_to_string(&ran).unwrap(), "ran");
    }

    /// The base commit's check, by the starting thread's pidfd: a child
    /// whose thread already ended (its pidfd readable) never runs, the
    /// start failing with `ESRCH`, as when that thread died between the
    /// fork and the `prctl`; started from a live thread, the same program
    /// runs. The thread here is one that opened its pidfd and ended.
    #[test]
    fn a_child_whose_thread_is_already_gone_never_runs() {
        let scratch = crate::test_support::Scratch::new("thread-gone");
        let ran = scratch.path().join("ran");
        let script = scratch.path().join("program");
        crate::test_support::write_executable(
            &script,
            format!("#!/bin/sh\nprintf ran > '{}'\n", ran.display()).as_bytes(),
            0o755,
        );
        let start = || {
            ChildCommand::new(&script)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .reset_signals()
        };
        let gone = std::thread::spawn(|| ThreadDeath::open_this_thread().unwrap())
            .join()
            .unwrap();
        // `join` returns when the thread let go of its memory, a moment
        // before the kernel marks it dead: wait (bounded) for its pidfd.
        let mut fds = [PollFd::new(&gone, PollFlags::IN)];
        let bound = Timespec {
            tv_sec: 10,
            tv_nsec: 0,
        };
        assert_eq!(
            poll(&mut fds, Some(&bound)).unwrap(),
            1,
            "the thread never ended"
        );
        assert!(super::thread_ended(gone.as_fd()).unwrap());

        let refused = start().killed_with_thread_of(gone).spawn();
        assert_eq!(
            refused.map(|_| ()).unwrap_err().raw_os_error(),
            Some(libc::ESRCH)
        );
        assert!(!ran.exists(), "the program ran with its thread gone");

        // From a thread that lives until the program ended.
        let status = std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    let mut tied = start().killed_with_thread().spawn().unwrap();
                    child::wait_within(&mut tied, child::WAIT, "the tied program")
                })
                .join()
                .unwrap()
        });
        assert!(status.success());
        assert_eq!(std::fs::read_to_string(&ran).unwrap(), "ran");
    }

    /// A start that failed keeps the system's error number, and says it
    /// with its name: what the base commit's log needs (a hook's `ESRCH`
    /// has no kind of its own).
    #[test]
    fn a_failed_start_says_its_error_number() {
        let says = |why: SpawnError| ExecError::Spawn(why).to_string();
        assert_eq!(
            says(SpawnError::os(libc::ESRCH)),
            "could not start the program: uncategorized error (errno 3, ESRCH)"
        );
        assert_eq!(
            says(SpawnError::from(io::Error::from_raw_os_error(libc::EINVAL))),
            "could not start the program: invalid input parameter (errno 22, EINVAL)"
        );
        assert_eq!(
            says(SpawnError::from(rustix::io::Errno::NODEV)),
            "could not start the program: uncategorized error (errno 19, ENODEV)"
        );
        // A number the table does not name; an error with no number.
        assert_eq!(
            says(SpawnError::os(4000)),
            "could not start the program: uncategorized error (errno 4000)"
        );
        assert_eq!(
            says(SpawnError::from(io::Error::from(io::ErrorKind::Other))),
            "could not start the program: other error"
        );
        // The stand-in runner's own start keeps it too.
        let missing = SpawnError::from(io::Error::from_raw_os_error(libc::EACCES));
        assert_eq!(missing.errno, Some(libc::EACCES));
        assert_eq!(missing.kind, io::ErrorKind::PermissionDenied);
    }

    // The environment of a Flatpak run as the user: the person's `HOME` and
    // `XDG_DATA_HOME`, kept only as absolute, plain, short folders. The
    // runs through a stand-in runner are in `flatpak_argv/tests.rs`.

    #[cfg(feature = "net")]
    mod flatpak_env {
        use super::*;

        fn env(home: Option<&str>, data: Option<&str>) -> FlatpakEnv {
            FlatpakEnv {
                home: home.map(PathBuf::from),
                xdg_data_home: data.map(PathBuf::from),
            }
        }

        fn kept(env: FlatpakEnv) -> Vec<(&'static str, String)> {
            env.variables()
                .into_iter()
                .map(|(name, path)| (name, path.to_string_lossy().into_owned()))
                .collect()
        }

        #[test]
        fn an_absolute_plain_folder_is_kept_and_named_as_flatpak_reads_it() {
            assert_eq!(
                kept(env(Some("/home/user"), Some("/home/user/.local/share"))),
                [
                    ("HOME", "/home/user".to_string()),
                    ("XDG_DATA_HOME", "/home/user/.local/share".to_string()),
                ]
            );
            // Each alone, and neither: no other variable ever.
            assert_eq!(
                kept(env(Some("/home/user"), None)),
                [("HOME", "/home/user".to_string())]
            );
            assert_eq!(
                kept(env(None, Some("/data"))),
                [("XDG_DATA_HOME", "/data".to_string())]
            );
            assert!(kept(FlatpakEnv::default()).is_empty());
        }

        #[test]
        fn a_relative_parent_nul_or_overlong_folder_is_dropped_not_repaired() {
            for bad in [
                "home/alice",
                "./data",
                "",
                "/home/../etc",
                "/home/user/..",
                "/..",
                "/home/us\0er",
            ] {
                assert!(kept(env(Some(bad), Some(bad))).is_empty(), "{bad:?}");
            }
            // The 4096-byte limit is inclusive.
            let at_max = format!("/{}", "a".repeat(FLATPAK_ENV_PATH_MAX - 1));
            let over = format!("/{}", "a".repeat(FLATPAK_ENV_PATH_MAX));
            assert_eq!(at_max.len(), FLATPAK_ENV_PATH_MAX);
            let (at_max, over) = (at_max.as_str(), over.as_str());
            assert_eq!(kept(env(Some(at_max), Some(over))).len(), 1);
            assert_eq!(kept(env(Some(over), Some(at_max)))[0].0, "XDG_DATA_HOME");
            // One bad value does not drop the good one.
            assert_eq!(
                kept(env(Some("relative"), Some("/data"))),
                [("XDG_DATA_HOME", "/data".to_string())]
            );
        }

        #[test]
        fn a_runner_given_a_bad_folder_keeps_none_of_it() {
            let exec = Exec::Refuse.with_flatpak_env(env(Some("/a/../b"), Some("/ok")));
            assert!(matches!(exec, Exec::Refuse));
            let stand_in = Exec::stand_in(Path::new("/nonexistent-stand-in-root"))
                .with_flatpak_env(env(Some("/a/../b"), Some("/ok")));
            let Exec::StandIn(stand_in) = stand_in else {
                panic!("a stand-in stays a stand-in");
            };
            assert_eq!(stand_in.flatpak_env.home, None);
            assert_eq!(
                stand_in.flatpak_env.xdg_data_home,
                Some(PathBuf::from("/ok"))
            );
        }
    }

    // Root runs, under the stand-in runner: `tests/fixtures/fake-pacman` at
    // `<sandbox>/usr/bin/pacman`, which accepts only the helper's argv shapes
    // and starts nothing real.

    mod gpgv {
        use super::*;
        use crate::test_support::Scratch;
        use rustix::fs::{memfd_create, MemfdFlags};
        use sha2::{Digest, Sha256};

        /// Set in the child run of
        /// [`a_signature_already_at_descriptor_3_reaches_the_program`]: the
        /// sandbox it runs the stand-in under.
        const CHILD_VAR: &str = "HYPRNUX_STORE_TEST_FD3_SANDBOX";

        fn fixture(name: &str) -> std::path::PathBuf {
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures")
                .join(name)
        }

        /// A sandbox holding `fake-gpgv` as its `usr/bin/gpgv`, by hard link
        /// (see `mutations::place`).
        fn sandbox() -> Scratch {
            let scratch = Scratch::new("gpgv-stand-in");
            std::fs::create_dir_all(scratch.path().join("usr/bin")).unwrap();
            crate::test_support::place_fixture(
                fixture("fake-gpgv"),
                scratch.path().join("usr/bin/gpgv"),
            );
            scratch
        }

        /// `bytes` in a memfd, its offset left at the end: the runner reads
        /// it from the start.
        fn memfd(bytes: &[u8]) -> OwnedFd {
            let fd = memfd_create("gpgv-input", MemfdFlags::CLOEXEC).unwrap();
            let mut left = bytes;
            while !left.is_empty() {
                let n = rustix::io::write(&fd, left).unwrap();
                left = &left[n..];
            }
            fd
        }

        /// What `fake-gpgv` takes for a good signature of `data`.
        fn good_signature(data: &[u8]) -> Vec<u8> {
            let hex = crate::hex::hex(&Sha256::digest(data));
            let mut signature = vec![0x89];
            signature.extend_from_slice(hex.as_bytes());
            signature
        }

        fn input(data: &[u8], signature: &[u8]) -> CallInput {
            CallInput {
                stdin: memfd(data),
                fd3: memfd(signature),
            }
        }

        fn refused(result: Result<Output, ExecError>, why: &str) {
            match result {
                Err(ExecError::Refused(text)) => assert!(text.contains(why), "{text}"),
                other => panic!("{why}: {other:?}"),
            }
        }

        #[test]
        fn only_gpgv_takes_inputs_and_only_with_them() {
            let conf = call(Program::PacmanConf, &[], SHORT);
            let pacman = call(Program::Pacman, &[], SHORT);
            let answer = || FixtureAnswer::Output {
                status: ExitKind::Code(0),
                stdout: Vec::new(),
                stderr: Vec::new(),
            };
            let fixture = FixtureExec::new()
                .answering(conf, answer())
                .answering(GPGV_VERIFY, answer())
                .into_shared();
            let scratch = sandbox();
            for exec in [
                Exec::Refuse,
                Exec::Fixture(fixture.clone()),
                Exec::stand_in(scratch.path()),
            ] {
                refused(
                    exec.run_with_input(&conf, input(b"", b"")),
                    "takes no input",
                );
                refused(
                    exec.run_with_input(&pacman, input(b"", b"")),
                    "takes no input",
                );
                refused(exec.run(&GPGV_VERIFY), "runs only with its inputs");
            }
            // Refused before the fixture was asked.
            assert_eq!(fixture.runs(), 0);
        }

        #[test]
        fn a_fixture_with_no_gpgv_answer_refuses() {
            let exec = FixtureExec::new().into_exec();
            refused(
                exec.run_with_input(&GPGV_VERIFY, input(b"data", b"sig")),
                "no fixture for /usr/bin/gpgv --homedir /var/empty",
            );
        }

        #[test]
        fn the_stand_in_reads_the_data_on_stdin_and_the_signature_at_3() {
            let scratch = sandbox();
            let exec = Exec::stand_in(scratch.path());
            let data = b"the package bytes";
            let good = exec
                .run_with_input(&GPGV_VERIFY, input(data, &good_signature(data)))
                .unwrap();
            let text = String::from_utf8(good.stdout).unwrap();
            assert_eq!(good.status, ExitKind::Code(0), "{text}");
            assert!(text.contains("[GNUPG:] GOODSIG "), "{text}");
            assert!(text.contains("[GNUPG:] VALIDSIG "), "{text}");
            let bad = exec
                .run_with_input(&GPGV_VERIFY, input(b"other bytes", &good_signature(data)))
                .unwrap();
            assert_eq!(bad.status, ExitKind::Code(1));
            assert!(String::from_utf8(bad.stdout)
                .unwrap()
                .contains("[GNUPG:] BADSIG "));
        }

        #[test]
        fn a_gpgv_stand_in_that_cannot_apply_refuses() {
            use std::os::unix::fs::symlink;
            let scratch = sandbox();
            let exec = Exec::stand_in(scratch.path());
            let gpgv = scratch.path().join("usr/bin/gpgv");
            let data = b"data";
            let run = || exec.run_with_input(&GPGV_VERIFY, input(data, &good_signature(data)));
            std::fs::remove_file(&gpgv).unwrap();
            refused(run(), "is missing");
            symlink(fixture("fake-gpgv"), &gpgv).unwrap();
            refused(run(), "is a link");
            std::fs::remove_file(&gpgv).unwrap();
            // A copy of the real program, when there is one to copy.
            if Path::new("/usr/bin/gpgv").is_file() {
                std::fs::copy("/usr/bin/gpgv", &gpgv).unwrap();
                std::fs::set_permissions(&gpgv, std::fs::Permissions::from_mode(0o755)).unwrap();
                refused(run(), "a copy of the real program");
            }
        }

        /// Run alone in a child process, whose descriptor 3 is free: the
        /// signature's memfd is put there before the run, where a `dup2`
        /// onto itself would leave it close-on-exec. Does nothing in the
        /// parent's run.
        #[test]
        fn fd3_child() {
            let Some(base) = std::env::var_os(CHILD_VAR) else {
                return;
            };
            // Descriptor 3 must be free: whatever the parent held open
            // without close-on-exec when it started this process (another
            // test's file, at that moment) is closed first, as the real
            // spawn does (`close_range`) before it places the input.
            // SAFETY: `close_range` is a plain system call: three integer
            // arguments, no pointer. This process holds nothing at 3 or
            // above that it still uses: it has not opened anything yet.
            let closed = unsafe {
                libc::syscall(
                    libc::SYS_close_range,
                    libc::c_long::from(INPUT_FD),
                    libc::c_long::from(u32::MAX),
                    0 as libc::c_long,
                )
            };
            assert_eq!(closed, 0, "{}", io::Error::last_os_error());
            let data = b"the package bytes";
            let signature = memfd(&good_signature(data));
            let at_3 = if signature.as_raw_fd() == INPUT_FD {
                signature
            } else {
                fcntl_dupfd_cloexec(&signature, INPUT_FD).unwrap()
            };
            assert_eq!(at_3.as_raw_fd(), INPUT_FD, "descriptor 3 is taken");
            let exec = Exec::stand_in(Path::new(&base));
            let output = exec
                .run_with_input(
                    &GPGV_VERIFY,
                    CallInput {
                        stdin: memfd(data),
                        fd3: at_3,
                    },
                )
                .unwrap();
            assert_eq!(
                output.status,
                ExitKind::Code(0),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert!(String::from_utf8(output.stdout)
                .unwrap()
                .contains("[GNUPG:] GOODSIG "));
        }

        /// Runs the child above in a new process of this test binary.
        /// `leaked` are descriptors the child is started holding without
        /// close-on-exec, as a library's plain `open` in another test thread
        /// would leave them to a child started at that moment. They are put
        /// there between `fork` and `exec` (`dup2` of `/dev/null`), in the
        /// child alone, so no timing is involved and no other test sees them.
        fn run_fd3_child(leaked: &'static [RawFd]) {
            use std::os::unix::process::CommandExt;

            let scratch = sandbox();
            // This test binary again, running only the child above.
            #[allow(clippy::disallowed_methods)]
            let mut command = std::process::Command::new(std::env::current_exe().unwrap());
            command
                .args([
                    "--exact",
                    "process::tests::gpgv::fd3_child",
                    "--test-threads=1",
                ])
                .env(CHILD_VAR, scratch.path())
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            // SAFETY: the closure runs between `fork` and `exec` and calls
            // only `dup2`, an async-signal-safe system call: no allocation,
            // no lock. Descriptor 0 is `/dev/null` (`Stdio::null` above),
            // and `dup2` leaves the copy without close-on-exec.
            unsafe {
                command.pre_exec(move || {
                    for &fd in leaked {
                        if libc::dup2(0, fd) != fd {
                            return Err(io::Error::last_os_error());
                        }
                    }
                    Ok(())
                });
            }
            let run = command.spawn().unwrap();
            let output = child::output_within(run, child::WAIT, "fd3_child");
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && stdout.contains("1 passed"),
                "{stdout}{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }

        #[test]
        fn a_signature_already_at_descriptor_3_reaches_the_program() {
            run_fd3_child(&[]);
        }

        /// The race behind the test above, made certain: the child is
        /// started holding descriptors 3 and 4 without close-on-exec, as it
        /// is when another test's file is open at that moment. It closes
        /// what it inherited before it counts on descriptor 3.
        #[test]
        fn a_signature_reaches_the_program_at_3_whatever_the_child_inherited() {
            run_fd3_child(&[3, 4]);
        }
    }

    // The descriptors a started program is left with: 0, 1 and 2, and the
    // input descriptor where the spawn places one.

    pub(super) mod child_descriptors {
        use super::*;
        use rustix::fs::{memfd_create, MemfdFlags};

        use super::super::child_command::{object_id, place_at_input_fd, put_back, Aside, LowFds};

        /// Two descriptors open WITHOUT close-on-exec, as a library that
        /// opens a file with a plain `open` leaves them: one among the
        /// lowest free numbers, one high. Opened by the test itself, so no
        /// timing is involved. They stay open until dropped.
        pub(in crate::process) fn leaks() -> Vec<OwnedFd> {
            let base = memfd_create("leak", MemfdFlags::CLOEXEC).unwrap();
            let leaks: Vec<OwnedFd> = [3, 500]
                .into_iter()
                .map(|lowest| {
                    let leak = fcntl_dupfd_cloexec(&base, lowest).unwrap();
                    fcntl_setfd(&leak, FdFlags::empty()).unwrap();
                    leak
                })
                .collect();
            for leak in &leaks {
                let flags = rustix::io::fcntl_getfd(leak).unwrap();
                assert!(!flags.contains(FdFlags::CLOEXEC), "the leak is a leak");
            }
            leaks
        }

        /// Makes `close_range` answer `ENOSYS` to the children this
        /// thread starts, until dropped.
        pub(in crate::process) struct NoCloseRange;

        impl NoCloseRange {
            pub(in crate::process) fn set() -> Self {
                NO_CLOSE_RANGE.with(|flag| flag.set(true));
                Self
            }
        }

        impl Drop for NoCloseRange {
            fn drop(&mut self) {
                NO_CLOSE_RANGE.with(|flag| flag.set(false));
            }
        }

        /// The descriptors bash holds when `spawn` starts it with `input`
        /// at descriptor 3 (`ls` of its own `/proc` entry, run by a child
        /// bash so that `ls`'s own are not in the list), sorted.
        fn survivors(input: Option<OwnedFd>) -> Vec<RawFd> {
            let mut spawned = spawn(
                Path::new("/usr/bin/bash"),
                Program::TestEnv,
                ["-c", "ls /proc/$$/fd; :"],
                Stdio::null(),
                input,
                false,
                false,
            )
            .unwrap();
            let deadline = Instant::now() + child::WAIT;
            let (said, read) = child::read_until(&[spawned.stdout.as_fd()], deadline, |_| false);
            let ended = child::ended_by(spawned.running.pidfd.as_fd(), deadline);
            if read != child::Read::Ended || !ended {
                child::kill(&mut spawned.running.child, spawned.running.pidfd.as_fd());
                spawned.running.reaped = true;
                panic!(
                    "bash did not list its descriptors within {:?}: {}",
                    child::WAIT,
                    child::said_text(&said)
                );
            }
            let listing = String::from_utf8(said.concat()).unwrap();
            let status = spawned.running.child.wait().unwrap();
            spawned.running.reaped = true;
            assert!(status.success(), "{status:?}");
            let mut fds: Vec<RawFd> = listing.lines().map(|fd| fd.parse().unwrap()).collect();
            fds.sort_unstable();
            fds
        }

        fn input() -> OwnedFd {
            memfd_create("input", MemfdFlags::CLOEXEC).unwrap()
        }

        #[test]
        fn only_0_1_2_survive_a_descriptor_without_cloexec() {
            let leaks = leaks();
            assert_eq!(survivors(None), [0, 1, 2]);
            drop(leaks);
        }

        #[test]
        fn the_input_descriptor_is_the_only_one_above_2() {
            let leaks = leaks();
            assert_eq!(survivors(Some(input())), [0, 1, 2, INPUT_FD]);
            drop(leaks);
        }

        #[test]
        fn without_close_range_the_fallback_keeps_the_same_descriptors() {
            let _no_close_range = NoCloseRange::set();
            let leaks = leaks();
            assert_eq!(survivors(None), [0, 1, 2]);
            assert_eq!(survivors(Some(input())), [0, 1, 2, INPUT_FD]);
            drop(leaks);
        }

        /// `std` reports a failed `exec` through a close-on-exec pipe the
        /// child keeps open until then: marking the descriptors, never
        /// closing them, leaves it, and the parent still gets the error.
        #[test]
        fn a_failed_exec_still_reaches_the_parent() {
            let scratch = crate::test_support::Scratch::new("failed-exec");
            let script = scratch.path().join("no-interpreter");
            crate::test_support::write_executable(
                &script,
                "#!/nonexistent/interpreter\n".as_bytes(),
                0o755,
            );
            for no_close_range in [false, true] {
                let _switch = no_close_range.then(NoCloseRange::set);
                let result = spawn(
                    &script,
                    Program::TestEnv,
                    std::iter::empty::<&str>(),
                    Stdio::null(),
                    None,
                    false,
                    false,
                );
                assert!(
                    matches!(result, Err(ExecError::Missing(Program::TestEnv))),
                    "{:?}",
                    result.err()
                );
            }
        }

        // The descriptors a child may be started with, and the one that
        // reports a failed `exec` (`LowFds`). Each runs alone in a fresh
        // process of this test binary, whose descriptors 0, 1 and 2 are all
        // it has: the test binary's own threads open and close descriptors,
        // so descriptor 3 could not be made free here.

        const SCENARIO_VAR: &str = "HYPRNUX_STORE_TEST_LOW_FDS";

        /// This test binary again, running only `low_fds_child` on
        /// `scenario`, in a process of its own. It must pass. Started through
        /// `ChildCommand`, so that it inherits nothing above 2 from this
        /// process, where other tests run in parallel and leave descriptors
        /// open on purpose (`leaks`).
        fn in_a_fresh_process(scenario: &str) {
            let run = ChildCommand::new(std::env::current_exe().unwrap())
                .args([
                    "--ignored",
                    "--exact",
                    "process::tests::child_descriptors::low_fds_child",
                    "--nocapture",
                    "--test-threads=1",
                ])
                .env(SCENARIO_VAR, scenario)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            let output = child::output_within(run, child::WAIT, scenario);
            let text = format!(
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            assert!(
                output.status.success() && text.contains("1 passed"),
                "{scenario}: {text}"
            );
        }

        /// Descriptor 3 free, as a fresh process leaves it.
        #[test]
        fn a_failed_exec_is_an_error_with_descriptor_3_free() {
            in_a_fresh_process("free");
        }

        /// Descriptor 3 taken by another object.
        #[test]
        fn a_failed_exec_is_an_error_with_descriptor_3_taken() {
            in_a_fresh_process("taken");
        }

        /// Descriptor 0 closed: the lowest free numbers are 0 and 3, the
        /// pair `pipe2` takes for `std`'s error pipe when nothing holds them.
        #[test]
        fn a_failed_exec_is_an_error_with_a_free_descriptor_below_3() {
            in_a_fresh_process("hole");
            in_a_fresh_process("hole-taken");
        }

        /// Starts with an input at once, from several threads, in the
        /// state above.
        #[test]
        fn concurrent_starts_with_an_input_keep_their_own() {
            in_a_fresh_process("threads");
            in_a_fresh_process("hole-threads");
        }

        /// Another thread opens and closes a descriptor of its own at 3 all
        /// along, as any thread of the store may: no start is refused for it,
        /// a failed `exec` is still an error, and each program finds its own
        /// input at 3, never the other thread's file.
        #[test]
        fn another_threads_descriptor_3_never_refuses_a_start() {
            in_a_fresh_process("churn");
        }

        #[test]
        fn the_standard_numbers_are_held_during_a_start_and_given_back() {
            in_a_fresh_process("holds");
        }

        /// The child replaces whatever is at descriptor 3, puts it back when
        /// the start fails, and copies only the object the parent read from
        /// the input.
        #[test]
        fn the_child_sets_descriptor_3_aside_and_puts_it_back() {
            in_a_fresh_process("aside");
        }

        /// A memfd (close-on-exec) holding `text`, at a descriptor from 50
        /// up: the low numbers stay as the scenario leaves them.
        fn high_memfd(text: &str) -> OwnedFd {
            let low = memfd_create("scenario", MemfdFlags::CLOEXEC).unwrap();
            rustix::io::write(&low, text.as_bytes()).unwrap();
            fcntl_dupfd_cloexec(&low, 50).unwrap()
        }

        fn is_free(fd: RawFd) -> bool {
            // SAFETY: `fcntl(F_GETFD)` only reads a descriptor's flags, or
            // fails with `EBADF`.
            unsafe { libc::fcntl(fd, libc::F_GETFD) == -1 }
        }

        /// What `fd` holds, read in place (no offset moved).
        fn text_at(fd: RawFd) -> String {
            // SAFETY: the caller's descriptor is open (checked by its test).
            let fd = unsafe { BorrowedFd::borrow_raw(fd) };
            let mut text = [0u8; 16];
            let count = rustix::io::pread(fd, &mut text, 0).unwrap();
            String::from_utf8_lossy(&text[..count]).into_owned()
        }

        /// One start with `input` at descriptor 3 of a program that cannot
        /// run (it is no file), then of one that reads the input.
        fn start_with_input(input: &OwnedFd) {
            let copy = || fcntl_dupfd_cloexec(input, 50).unwrap();
            let failing = ChildCommand::new("/nonexistent/gpgv")
                .input_at_fd3(copy())
                .unwrap();
            match failing.spawn() {
                Err(why) => assert_eq!(why.kind(), io::ErrorKind::NotFound, "{why}"),
                Ok(mut child) => {
                    let _ = child.wait();
                    panic!("a program that cannot be run was reported as started");
                }
            }
            rustix::fs::seek(input, SeekFrom::Start(0)).unwrap();
            let mut child = ChildCommand::new("/usr/bin/bash")
                .args(["-c", "read -r line <&3 && [ \"$line\" = signature ]"])
                .input_at_fd3(copy())
                .unwrap()
                .spawn()
                .unwrap();
            let status = child::wait_within(&mut child, child::WAIT, "the reading child");
            assert!(
                status.success(),
                "the child did not read its input: {status:?}"
            );
        }

        #[test]
        #[ignore = "runs alone in a fresh process, started by the tests that name it"]
        fn low_fds_child() {
            let Ok(scenario) = std::env::var(SCENARIO_VAR) else {
                return;
            };
            assert!(is_free(3), "descriptor 3 is taken in the fresh process");
            let input = high_memfd("signature\n");
            let foreign = scenario.contains("taken").then(|| {
                let at_3 = fcntl_dupfd_cloexec(high_memfd("foreign\n"), 3).unwrap();
                assert_eq!(at_3.as_raw_fd(), 3);
                at_3
            });
            if scenario.contains("hole") || scenario == "holds" || scenario == "aside" {
                // SAFETY: closing descriptor 0 of this test's own process,
                // which nothing reads.
                assert_eq!(unsafe { libc::close(0) }, 0);
            }
            match scenario.as_str() {
                "free" | "taken" | "hole" | "hole-taken" => start_with_input(&input),
                "threads" | "hole-threads" => std::thread::scope(|scope| {
                    for _ in 0..4 {
                        scope.spawn(|| {
                            let own = high_memfd("signature\n");
                            for _ in 0..15 {
                                start_with_input(&own);
                            }
                        });
                    }
                }),
                "churn" => {
                    let stop = std::sync::atomic::AtomicBool::new(false);
                    std::thread::scope(|scope| {
                        scope.spawn(|| {
                            let foreign = high_memfd("foreign\n");
                            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                                drop(fcntl_dupfd_cloexec(&foreign, 3).unwrap());
                            }
                        });
                        // Stops the other thread even when a start panics.
                        struct Stop<'a>(&'a std::sync::atomic::AtomicBool);
                        impl Drop for Stop<'_> {
                            fn drop(&mut self) {
                                self.0.store(true, std::sync::atomic::Ordering::Relaxed);
                            }
                        }
                        let _stop = Stop(&stop);
                        for _ in 0..200 {
                            start_with_input(&input);
                        }
                    });
                }
                "holds" => {
                    let held = LowFds::hold(&input).unwrap();
                    for fd in 0..=2 {
                        assert!(!is_free(fd), "descriptor {fd} is free during a start");
                    }
                    assert!(is_free(INPUT_FD), "descriptor 3 is held");
                    drop(held);
                    assert!(is_free(0), "descriptor 0 was not given back");
                }
                "aside" => {
                    let id = |fd: &OwnedFd| object_id(fd.as_fd()).unwrap();
                    // Descriptor 3 free: the input goes there, and only there.
                    let aside = place_at_input_fd(input.as_fd(), id(&input)).unwrap();
                    assert!(matches!(aside, Aside::Free), "{aside:?}");
                    assert_eq!(text_at(3), "signature\n");
                    put_back(aside);
                    assert!(is_free(3), "descriptor 3 was not freed");
                    // Descriptor 3 holds another object, which no one saw.
                    let other = high_memfd("other\n");
                    let at_3 = fcntl_dupfd_cloexec(&other, 3).unwrap();
                    assert_eq!(at_3.as_raw_fd(), 3);
                    let aside = place_at_input_fd(input.as_fd(), id(&input)).unwrap();
                    let Aside::Moved(copy) = aside else {
                        panic!("{aside:?}");
                    };
                    assert!(copy > 3);
                    assert_eq!(text_at(3), "signature\n");
                    let flags = rustix::io::fcntl_getfd(&at_3).unwrap();
                    assert!(!flags.contains(FdFlags::CLOEXEC), "3 is closed at exec");
                    // SAFETY: the copy is open until `put_back` below; this
                    // borrow ends before it.
                    let copy_fd = unsafe { BorrowedFd::borrow_raw(copy) };
                    let flags = rustix::io::fcntl_getfd(copy_fd).unwrap();
                    assert!(flags.contains(FdFlags::CLOEXEC), "the copy survives exec");
                    put_back(aside);
                    assert_eq!(text_at(3), "other\n", "descriptor 3 was not put back");
                    assert!(is_free(copy), "the copy set aside is left open");
                    // A source that is not the input's object is refused, and
                    // descriptor 3 is left as it is.
                    let refused = place_at_input_fd(input.as_fd(), id(&other)).unwrap_err();
                    assert_eq!(refused.raw_os_error(), Some(libc::EBADF));
                    assert_eq!(text_at(3), "other\n", "descriptor 3 was replaced");
                    // The source already at 3 only loses close-on-exec.
                    fcntl_setfd(&at_3, FdFlags::CLOEXEC).unwrap();
                    let aside = place_at_input_fd(at_3.as_fd(), id(&at_3)).unwrap();
                    assert!(matches!(aside, Aside::Source), "{aside:?}");
                    let flags = rustix::io::fcntl_getfd(&at_3).unwrap();
                    assert!(!flags.contains(FdFlags::CLOEXEC));
                    return;
                }
                other => panic!("no scenario {other}"),
            }
            // Nothing the start held is left open, and what was another's
            // is as it was.
            match &foreign {
                Some(foreign) => {
                    assert_eq!(foreign.as_raw_fd(), 3);
                    assert_eq!(text_at(3), "foreign\n");
                }
                None if scenario != "holds" => assert!(is_free(3), "descriptor 3 leaked"),
                None => {}
            }
        }

        /// The files of `src/` the scan below does not read, each part of a
        /// separate binary built without this file, so with no
        /// `ChildCommand` to go through:
        ///
        /// - the AUR build's stage program starts its processes in its own
        ///   place, `bin/aurbuild-stage/system.rs`'s `run`, as root of a
        ///   build container;
        /// - the AUR checker's plan mode, `aurcheck/plan.rs`'s `exec`,
        ///   replaces the checker with pacman (a fixed program, its argv
        ///   an array, the environment cleared) and starts no other process.
        const SEPARATE_PROGRAMS: [&str; 2] = ["bin/aurbuild-stage/system.rs", "aurcheck/plan.rs"];

        /// The scan exempts these two files and nothing else, and each is
        /// there and has exactly one `Command::new`.
        #[test]
        fn the_scan_exempts_the_two_separate_programs_only() {
            assert_eq!(
                SEPARATE_PROGRAMS,
                ["bin/aurbuild-stage/system.rs", "aurcheck/plan.rs"]
            );
            for file in SEPARATE_PROGRAMS {
                let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("src").join(file);
                let text = std::fs::read_to_string(path).unwrap();
                assert_eq!(text.matches("Command::new(").count(), 1, "{file}");
            }
        }

        /// A file of `src/` (`relative` to it) the scan for `Command` skips
        /// as test code, by its name only: `tests.rs`, `*_tests.rs`,
        /// `test_support.rs` or `testing.rs`, or any file under a `tests/`
        /// directory. A name that merely contains `test` (`attestation.rs`,
        /// `latest/`, `test_runner.rs`) is scanned.
        fn is_test_file(relative: &Path) -> bool {
            let Some(name) = relative.file_name().and_then(|name| name.to_str()) else {
                return false;
            };
            let under_tests = relative
                .parent()
                .is_some_and(|dir| dir.components().any(|part| part.as_os_str() == "tests"));
            under_tests
                || matches!(name, "tests.rs" | "test_support.rs" | "testing.rs")
                || name.ends_with("_tests.rs")
        }

        #[test]
        fn the_scan_skips_only_test_files() {
            for scanned in [
                "attestation.rs",
                "latest/x.rs",
                "latest/tests_x.rs",
                "planner/test_runner.rs",
                "test_support/keyring.rs",
                "contest/tests.rs.bak",
            ] {
                assert!(!is_test_file(Path::new(scanned)), "{scanned} is skipped");
            }
            for skipped in [
                "tests.rs",
                "tests/x.rs",
                "app/tests/deep/x.rs",
                "app/view_tests.rs",
                "test_support.rs",
                "app/testing.rs",
            ] {
                assert!(is_test_file(Path::new(skipped)), "{skipped} is scanned");
            }
        }

        /// Every start of a process goes through `ChildCommand`, which
        /// hardens it last: no file of `src/` but this one names
        /// `Command::new` or `std::process::Command`, and here only
        /// `ChildCommand::new` calls `Command::new`, only `ChildCommand`
        /// registers hooks, and its `spawn` registers the hardening after
        /// every other one and starts the process right after it.
        ///
        /// Exempt: test code, which may start this test binary with its own
        /// `Command` (and an `allow` of the lint). That is a test file by its
        /// name ([`is_test_file`]), and a `#[cfg(test)] mod` block whose
        /// closing brace is at column 0 (this file's own tests). Comment
        /// lines are not read. The integration tests (`tests/`) are not under
        /// `src/`. Also exempt: the files of [`SEPARATE_PROGRAMS`].
        #[test]
        fn no_process_starts_outside_child_command() {
            fn walk(dir: &Path, found: &mut Vec<PathBuf>) {
                for entry in std::fs::read_dir(dir).unwrap() {
                    let path = entry.unwrap().path();
                    if path.is_dir() {
                        walk(&path, found);
                    } else if path.extension().is_some_and(|ext| ext == "rs") {
                        found.push(path);
                    }
                }
            }
            /// A line that is the `mod` item of a module (`pub mod`, ...).
            fn is_module(line: &str) -> bool {
                let mut words = line.split_whitespace();
                match words.next() {
                    Some("mod") => true,
                    Some(word) if word.starts_with("pub") => words.next() == Some("mod"),
                    _ => false,
                }
            }
            /// What the store ships of `source`.
            fn shipped(source: &str) -> String {
                let mut kept = String::new();
                let mut lines = source.lines().peekable();
                while let Some(line) = lines.next() {
                    if line == "#[cfg(test)]" {
                        while lines.next_if(|next| next.starts_with("#[")).is_some() {}
                        if lines.peek().is_some_and(|next| is_module(next)) {
                            let declaration = lines.next().unwrap();
                            if !declaration.ends_with(';') {
                                for inner in lines.by_ref() {
                                    if inner == "}" {
                                        break;
                                    }
                                }
                            }
                        }
                        continue;
                    }
                    if !line.trim_start().starts_with("//") {
                        kept.push_str(line);
                        kept.push('\n');
                    }
                }
                kept
            }
            /// `Command::new(` as a call of `Command` itself, not of a type
            /// whose name ends in it.
            fn bare_new(text: &str) -> Vec<usize> {
                text.match_indices("Command::new(")
                    .map(|(at, _)| at)
                    .filter(|&at| !text[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_'))
                    .collect()
            }
            /// A line that builds a process or names `std::process::Command`.
            fn names_command(line: &str) -> bool {
                let word = |name: &str| {
                    line.split(|c: char| !c.is_alphanumeric() && c != '_')
                        .any(|part| part == name)
                };
                !bare_new(line).is_empty() || (word("Command") && word("process"))
            }

            let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
            let mut files = Vec::new();
            walk(&src, &mut files);
            let mut read = 0;
            let mut own = String::new();
            for path in files {
                let relative = path.strip_prefix(&src).unwrap();
                if is_test_file(relative) {
                    continue;
                }
                read += 1;
                if SEPARATE_PROGRAMS.contains(&relative.to_str().unwrap()) {
                    continue;
                }
                let text = shipped(&std::fs::read_to_string(&path).unwrap());
                if relative == Path::new("process.rs") {
                    own = text;
                    continue;
                }
                if let Some(line) = text.lines().find(|line| names_command(line)) {
                    panic!("{} starts a process: {line}", relative.display());
                }
            }
            assert!(read > 20, "the check sees the sources");

            // Here: one `Command::new`, in `ChildCommand::new`, and the hooks
            // and the start of the process in `child_command`, whose private
            // field keeps the `Command` away from the rest of the file.
            let module = own.find("\nmod child_command {").unwrap();
            let module_end = module + own[module..].find("\n}\n").unwrap();
            let within = |at: usize| (module..module_end).contains(&at);
            let constructor = module + own[module..].find("fn new(program").unwrap();
            let constructor_end = constructor + own[constructor..].find("fn arg(").unwrap();
            let [new] = bare_new(&own)[..] else {
                panic!("one Command::new, in ChildCommand::new");
            };
            assert!((constructor..constructor_end).contains(&new));
            assert!(own.match_indices("pre_exec(").all(|(at, _)| within(at)));
            // The signals' two (`reset_signals`, `new_session`), the parent's
            // death, the base commit's mounts, and the hardening's two
            // (without and with an input).
            assert_eq!(own.matches("pre_exec(").count(), 6);
            assert!(own.match_indices(".command.").all(|(at, _)| within(at)));
            // `spawn`: the signals, then the parent's death, then the mounts,
            // then the hardening after every other hook, then the start.
            let spawn = module + own[module..].find("fn spawn(mut self)").unwrap();
            let body = &own[spawn..spawn + own[spawn..].find("fn harden(").unwrap()];
            let harden = body.find("self.harden(").unwrap();
            let signals = body.find("pre_exec(new_session)").unwrap();
            let death = body.find("pre_exec(move || death.arm())").unwrap();
            let mounts = body.find("pre_exec(move || mounts.mount())").unwrap();
            assert!(
                signals < death && death < mounts && mounts < harden,
                "the hooks' order"
            );
            assert_eq!(body.matches("pre_exec(").count(), 4, "four hooks in spawn");
            assert!(
                !body[harden..].contains("pre_exec("),
                "a hook after the hardening"
            );
            assert!(body[harden..].contains("self.command.spawn()"));
        }
    }

    // User queries: the print-mode plan on the private copy, as the user.

    mod queries {
        use super::*;
        use crate::backend::pacman::argv::{
            PackageRemove, RemoveMode, RootSync, RootTarget, SyncInstall,
        };
        use crate::backend::pacman::dbcopy::RuntimeDbCopy;
        use crate::backend::pacman::index::InstallTarget;
        use crate::test_support::{fixture_copy, Scratch};

        fn targets(names: &[&str]) -> Vec<InstallTarget> {
            names
                .iter()
                .map(|name| InstallTarget::ByName(name.parse().unwrap()))
                .collect()
        }

        fn plan(copy: &RuntimeDbCopy, names: &[&str]) -> Query {
            Query::new(Stage::Plan, copy.plan_query(targets(names)).argv()).unwrap()
        }

        fn answer(stdout: &[u8], stderr: &[u8]) -> FixtureAnswer {
            FixtureAnswer::Output {
                status: ExitKind::Code(0),
                stdout: stdout.to_vec(),
                stderr: stderr.to_vec(),
            }
        }

        fn refused(result: Result<Output, ExecError>, why: &str) {
            match result {
                Err(ExecError::Refused(text)) => assert!(text.contains(why), "{text}"),
                other => panic!("{why}: {other:?}"),
            }
        }

        #[test]
        fn no_user_query_stage_runs_as_root() {
            for stage in USER_QUERY_STAGES {
                assert!(!stage.runs_as_root(), "{stage:?}");
            }
        }

        #[test]
        fn only_the_user_plan_stages_make_a_query() {
            let (_scratch, copy) = fixture_copy("query-stages");
            let install = copy.plan_query(targets(&["tree"])).argv();
            let remove = |mode| {
                let remove = PackageRemove::new(vec!["tree".parse().unwrap()], mode);
                copy.remove_query(&remove).argv()
            };
            let (remove, alone) = (
                remove(RemoveMode::WithOrphans),
                remove(RemoveMode::TargetsOnly),
            );
            for (stage, argv) in [
                (Stage::Plan, &install),
                (Stage::RemovePreview, &remove),
                (Stage::RemoveTargetsPreview, &alone),
            ] {
                assert_eq!(Query::new(stage, argv.clone()).unwrap().argv(), argv);
                // The same argv under any other stage, the shown one
                // included, which runs as the user too; the other user
                // stage refuses it by its allow-list.
                for other in Stage::ALL.into_iter().filter(|s| *s != stage) {
                    let refused = Query::new(other, argv.clone()).unwrap_err();
                    if USER_QUERY_STAGES.contains(&other) {
                        assert!(matches!(refused, QueryRefused::Argv(_)), "{other:?}");
                    } else {
                        assert_eq!(refused, QueryRefused::Stage(other));
                    }
                }
            }
        }

        #[test]
        fn a_removal_query_reads_the_copy_and_the_roots_removal_is_not_one() {
            let (_scratch, copy) = fixture_copy("query-remove");
            let names: Vec<crate::ident::PackageName> =
                vec!["tree".parse().unwrap(), "vlc".parse().unwrap()];
            let argv = copy
                .remove_query(&PackageRemove::new(names.clone(), RemoveMode::WithOrphans))
                .argv();
            let dbpath = copy.path().to_str().unwrap().to_string();
            assert_eq!(
                argv.as_slice(),
                [
                    "/usr/bin/pacman",
                    "--dbpath",
                    dbpath.as_str(),
                    "--logfile",
                    "/dev/null",
                    "-Rsp",
                    "--print-format",
                    "%n",
                    "--",
                    "tree",
                    "vlc",
                ]
                .map(OsString::from)
            );
            assert!(Query::new(Stage::RemovePreview, argv).is_ok());
            let id: TransactionId = "00112233445566778899aabbccddeeff".parse().unwrap();
            for mode in [RemoveMode::WithOrphans, RemoveMode::TargetsOnly] {
                let root = crate::backend::pacman::argv::RootRemove::new(names.clone(), mode);
                let app = PackageRemove::new(names.clone(), mode);
                for argv in [
                    root.plan_step(&id),
                    root.commit_step(&id),
                    app.plan_step(),
                    app.commit_step(),
                ] {
                    for stage in USER_QUERY_STAGES {
                        assert!(
                            matches!(Query::new(stage, argv.clone()), Err(QueryRefused::Argv(_))),
                            "{stage:?}: {}",
                            argv.display_for_reading()
                        );
                    }
                }
            }
        }

        #[test]
        fn another_builders_argv_is_not_a_plan() {
            let id: TransactionId = "00112233445566778899aabbccddeeff".parse().unwrap();
            let root = RootSync::new(vec![RootTarget::Name("tree".parse().unwrap())]);
            let install = SyncInstall::new(targets(&["tree"]));
            for argv in [
                install.argv(),
                install.commit_step(),
                root.plan_step(&id),
                root.download_step(&id),
            ] {
                assert!(
                    matches!(
                        Query::new(Stage::Plan, argv.clone()),
                        Err(QueryRefused::Argv(_))
                    ),
                    "{}",
                    argv.display_for_reading()
                );
            }
        }

        #[test]
        fn the_program_is_pacman_whatever_the_rest() {
            let (_scratch, copy) = fixture_copy("query-program");
            let mut parts = copy
                .plan_query(targets(&["tree"]))
                .argv()
                .as_slice()
                .to_vec();
            assert_eq!(check_query(Stage::Plan, &parts), Ok(()));
            for program in ["/usr/bin/env", "pacman", "/usr/local/bin/pacman", ""] {
                parts[0] = OsString::from(program);
                assert_eq!(
                    check_query(Stage::Plan, &parts),
                    Err(QueryRefused::Program(OsString::from(program)))
                );
            }
            assert_eq!(
                check_query(Stage::Plan, &[]),
                Err(QueryRefused::Program(OsString::new()))
            );
        }

        #[test]
        fn a_fixture_answers_only_its_exact_query_and_records_each() {
            let (_scratch, copy) = fixture_copy("query-fixture");
            let tree = plan(&copy, &["tree"]);
            let fixture = FixtureExec::new()
                .answering_query(
                    tree.argv().as_slice().to_vec(),
                    answer(b"extra/tree 2.3.2-1 44562\n", b""),
                )
                .into_shared();
            let exec = Exec::Fixture(fixture.clone());
            assert_eq!(
                exec.query(&tree).unwrap().stdout,
                b"extra/tree 2.3.2-1 44562\n"
            );
            // Another target set, more targets, another order: refused.
            let others = [
                plan(&copy, &["vlc"]),
                plan(&copy, &["tree", "vlc"]),
                plan(&copy, &[]),
            ];
            for other in &others {
                refused(
                    exec.query(other),
                    "no fixture for /usr/bin/pacman --dbpath ",
                );
            }
            let mut asked = vec![tree.argv().as_slice().to_vec()];
            asked.extend(others.iter().map(|q| q.argv().as_slice().to_vec()));
            assert_eq!(fixture.queries(), asked);
            assert_eq!(fixture.runs(), 4);
        }

        #[test]
        fn a_fixture_query_keeps_the_query_bounds() {
            let (_scratch, copy) = fixture_copy("query-bounds");
            let tree = plan(&copy, &["tree"]);
            let argv = tree.argv().as_slice().to_vec();
            let max = QUERY_LIMITS.stdout_max;
            let exec = FixtureExec::new()
                .answering_query(argv.clone(), answer(&vec![b'x'; max + 1], b""))
                .into_exec();
            assert_eq!(
                exec.query(&tree),
                Err(ExecError::StdoutTooLarge(Program::Pacman))
            );
            let kept = QUERY_LIMITS.stderr_max;
            let exec = FixtureExec::new()
                .answering_query(argv, answer(&vec![b'x'; max], &vec![b'e'; kept + 1]))
                .into_exec();
            let output = exec.query(&tree).unwrap();
            assert_eq!(output.stdout.len(), max);
            assert_eq!(output.stderr.len(), kept);
            assert!(output.stderr_truncated);
        }

        #[test]
        fn the_refusing_runner_runs_no_query() {
            let (_scratch, copy) = fixture_copy("query-refuse");
            refused(
                Exec::Refuse.query(&plan(&copy, &["tree"])),
                "this runner starts nothing (/usr/bin/pacman --dbpath ",
            );
        }

        /// A sandbox with `fake-pacman` as its `usr/bin/pacman`.
        fn stand_in() -> Scratch {
            let scratch = Scratch::new("query-stand-in");
            let base = scratch.path();
            std::fs::create_dir_all(base.join("usr/bin")).unwrap();
            std::fs::create_dir_all(base.join("fake")).unwrap();
            crate::test_support::place_fixture(
                Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fake-pacman"),
                base.join("usr/bin/pacman"),
            );
            scratch
        }

        #[test]
        fn the_stand_in_runs_the_query_argv() {
            let sandbox = stand_in();
            let fake = sandbox.path().join("fake");
            std::fs::write(fake.join("plan.stdout"), "extra/tree 2.3.2-1 44562\n").unwrap();
            std::fs::write(fake.join("plan.stderr"), "warning: noted\n").unwrap();
            std::fs::write(fake.join("plan.2.status"), "1\n").unwrap();
            let (_scratch, copy) = fixture_copy("query-stand-in-copy");
            let exec = Exec::stand_in(sandbox.path());
            let output = exec.query(&plan(&copy, &["tree"])).unwrap();
            assert_eq!(output.status, ExitKind::Code(0));
            assert_eq!(output.stdout, b"extra/tree 2.3.2-1 44562\n");
            assert_eq!(output.stderr, b"warning: noted\n");
            // Its own status, read as it is.
            let output = exec.query(&plan(&copy, &["tree", "vlc"])).unwrap();
            assert_eq!(output.status, ExitKind::Code(1));
            // The argv as built, the program aside.
            let log = std::fs::read_to_string(fake.join("pacman.log")).unwrap();
            let dbpath = copy.path().to_str().unwrap();
            assert_eq!(
                log,
                format!(
                    "--dbpath {dbpath} --logfile /dev/null -Sup --needed --print-format \
                     %r/%n\\ %v\\ %s -- tree \n\
                     --dbpath {dbpath} --logfile /dev/null -Sup --needed --print-format \
                     %r/%n\\ %v\\ %s -- tree vlc \n"
                )
            );
        }

        #[test]
        fn a_query_stand_in_that_cannot_apply_refuses() {
            let sandbox = stand_in();
            let (_scratch, copy) = fixture_copy("query-missing-copy");
            std::fs::remove_file(sandbox.path().join("usr/bin/pacman")).unwrap();
            refused(
                Exec::stand_in(sandbox.path()).query(&plan(&copy, &["tree"])),
                "is missing",
            );
        }
    }

    mod mutations {
        use super::*;
        use crate::backend::pacman::argv::{RootSync, RootTarget, SyncInstall};
        use crate::ident::PackageName;
        use crate::test_support::Scratch;
        use std::os::fd::AsFd;

        const OWN: &str = "00112233445566778899aabbccddeeff";
        const OTHER: &str = "ffeeddccbbaa99887766554433221100";

        fn own() -> TransactionId {
            OWN.parse().unwrap()
        }

        fn plan() -> RootSync {
            RootSync::new(vec![RootTarget::Name(
                "tree".parse::<PackageName>().unwrap(),
            )])
        }

        fn fixture(name: &str) -> std::path::PathBuf {
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures")
                .join(name)
        }

        /// A hard link to the fixture (`test_support::place_fixture`), so
        /// no test holds a stand-in open for writing.
        fn place(fixture: &Path, at: &Path) {
            crate::test_support::place_fixture(fixture, at);
        }

        /// A sandbox with the two stand-ins, the scenario folder, `mode`,
        /// and the run folder of [`OWN`].
        struct Sandbox {
            scratch: Scratch,
        }

        impl Sandbox {
            fn new(mode: &str) -> Self {
                let scratch = Scratch::new("stand-in");
                let base = scratch.path();
                std::fs::create_dir_all(base.join("usr/bin")).unwrap();
                place(&fixture("fake-pacman"), &base.join("usr/bin/pacman"));
                place(
                    &fixture("fake-pacman-conf"),
                    &base.join("usr/bin/pacman-conf"),
                );
                std::fs::create_dir_all(base.join("fake")).unwrap();
                std::fs::write(base.join("fake/mode"), mode).unwrap();
                std::fs::create_dir_all(base.join(format!("run/hyprnux-store/{OWN}/db"))).unwrap();
                Self { scratch }
            }

            fn base(&self) -> &Path {
                self.scratch.path()
            }

            fn exec(&self) -> Exec {
                Exec::stand_in(self.base())
            }

            fn write(&self, name: &str, data: &str) {
                std::fs::write(self.base().join("fake").join(name), data).unwrap();
            }

            fn log(&self) -> String {
                std::fs::read_to_string(self.base().join("fake/pacman.log")).unwrap_or_default()
            }
        }

        /// How long a test waits for a fake pacman's run: past it, the run
        /// is killed through its pidfd and the test fails, saying so.
        const RUN_WAIT: Duration = Duration::from_secs(60);

        /// Everything a run says until it ends, within [`RUN_WAIT`].
        struct Ran {
            status: ExitKind,
            stdout: Vec<u8>,
            stderr: Vec<u8>,
            relayed: Vec<Relayed>,
        }

        fn run_to_end(running: &mut RunningMutation) -> Ran {
            let mut ran = Ran {
                status: ExitKind::Code(-1),
                stdout: Vec::new(),
                stderr: Vec::new(),
                relayed: Vec::new(),
            };
            let deadline = Instant::now() + RUN_WAIT;
            loop {
                match running.next(&[], Some(deadline)).unwrap() {
                    MutationEvent::Output {
                        stream,
                        bytes,
                        relayed,
                    } => {
                        match stream {
                            Stream::Stdout => ran.stdout.extend(bytes),
                            Stream::Stderr => ran.stderr.extend(bytes),
                        }
                        ran.relayed.extend(relayed);
                    }
                    MutationEvent::Finished { status, relayed } => {
                        ran.status = status;
                        ran.relayed.extend(relayed);
                        return ran;
                    }
                    MutationEvent::Deadline => {
                        let _ = running.kill();
                        panic!("the run did not end within {RUN_WAIT:?}, killed")
                    }
                    other => panic!("unexpected {other:?}"),
                }
            }
        }

        fn mutation(stage: Stage, argv: Argv) -> Mutation {
            Mutation::new(stage, argv, &own(), MutationStdin::Null).unwrap()
        }

        #[test]
        fn a_mutation_takes_only_its_stage_and_its_transaction() {
            let id = own();
            let other: TransactionId = OTHER.parse().unwrap();
            assert!(Mutation::new(
                Stage::RootPlan,
                plan().plan_step(&id),
                &id,
                MutationStdin::Null
            )
            .is_ok());
            // Another stage's allow-list.
            assert!(matches!(
                Mutation::new(
                    Stage::Download,
                    plan().plan_step(&id),
                    &id,
                    MutationStdin::Null
                ),
                Err(MutationRefused::Argv(_))
            ));
            // Another transaction's folders.
            assert!(matches!(
                Mutation::new(
                    Stage::RootPlan,
                    plan().plan_step(&other),
                    &id,
                    MutationStdin::Null
                ),
                Err(MutationRefused::Argv(_))
            ));
            // A stage that never runs as root: the command shown to a person.
            let shown = SyncInstall::new(Vec::new()).argv();
            assert!(matches!(
                Mutation::new(Stage::Shown, shown, &id, MutationStdin::Null),
                Err(MutationRefused::Argv(GuardError::NotRoot(Stage::Shown)))
            ));
        }

        #[test]
        fn a_call_never_names_a_root_program() {
            let limits = Limits {
                timeout: Duration::from_secs(5),
                stdout_max: 1024,
                stderr_max: 1024,
            };
            let sandbox = Sandbox::new("ok");
            for program in [
                Program::Pacman,
                Program::SystemdRun,
                Program::SystemdInhibit,
            ] {
                assert!(!program.is_local_read());
                let wanted = Call {
                    program,
                    args: &["--version"],
                    class: CallClass::LocalRead,
                    limits,
                };
                let fixture = FixtureExec::new()
                    .answering(
                        wanted,
                        FixtureAnswer::Output {
                            status: ExitKind::Code(0),
                            stdout: Vec::new(),
                            stderr: Vec::new(),
                        },
                    )
                    .into_exec();
                for exec in [&Exec::Refuse, &fixture, &sandbox.exec()] {
                    assert!(
                        matches!(exec.run(&wanted), Err(ExecError::Refused(why)) if why.contains("never as a call")),
                        "{program:?}"
                    );
                }
            }
            assert_eq!(sandbox.log(), "", "the stand-in never ran");
        }

        #[test]
        fn only_the_real_and_stand_in_runners_start_a_root_run() {
            let run = mutation(Stage::RootPlan, plan().plan_step(&own()));
            assert!(matches!(
                Exec::Refuse.start(&run),
                Err(ExecError::Refused(_))
            ));
            let fixture = FixtureExec::new().into_exec();
            assert!(matches!(fixture.start(&run), Err(ExecError::Refused(_))));
        }

        fn refused(exec: &Exec, program: Program, why: &str) {
            match exec {
                Exec::StandIn(stand_in) => match stand_in.checked(program) {
                    Err(ExecError::Refused(text)) => assert!(text.contains(why), "{text}"),
                    other => panic!("{why}: {other:?}"),
                },
                _ => unreachable!(),
            }
        }

        /// The checks only: a stand-in that is the real program is never
        /// started here, even when a check is broken.
        #[test]
        fn a_stand_in_that_cannot_apply_refuses() {
            use std::os::unix::fs::symlink;
            let sandbox = Sandbox::new("ok");
            let exec = sandbox.exec();
            let pacman = sandbox.base().join("usr/bin/pacman");
            assert!(matches!(&exec, Exec::StandIn(s) if s.checked(Program::Pacman).is_ok()));
            assert!(exec.has_program(Program::PacmanConf));

            // Missing: a start refuses too, before anything runs.
            std::fs::remove_file(&pacman).unwrap();
            refused(&exec, Program::Pacman, "is missing");
            let run = mutation(Stage::RootPlan, plan().plan_step(&own()));
            assert!(matches!(exec.start(&run), Err(ExecError::Refused(_))));
            assert!(!exec.has_program(Program::Pacman));

            // A link, to the real program or to a fake.
            symlink("/usr/bin/pacman", &pacman).unwrap();
            refused(&exec, Program::Pacman, "is a link");
            std::fs::remove_file(&pacman).unwrap();
            symlink(fixture("fake-pacman"), &pacman).unwrap();
            refused(&exec, Program::Pacman, "is a link");
            std::fs::remove_file(&pacman).unwrap();

            // Not executable, or setuid.
            std::fs::copy(fixture("fake-pacman"), &pacman).unwrap();
            std::fs::set_permissions(&pacman, std::fs::Permissions::from_mode(0o644)).unwrap();
            refused(&exec, Program::Pacman, "not an executable file");
            std::fs::set_permissions(&pacman, std::fs::Permissions::from_mode(0o4755)).unwrap();
            refused(&exec, Program::Pacman, "setuid or setgid");
            std::fs::remove_file(&pacman).unwrap();

            // A copy of the real program, when there is one to copy.
            if Path::new("/usr/bin/pacman").is_file() {
                std::fs::copy("/usr/bin/pacman", &pacman).unwrap();
                std::fs::set_permissions(&pacman, std::fs::Permissions::from_mode(0o755)).unwrap();
                refused(&exec, Program::Pacman, "a copy of the real program");
            }
        }

        #[test]
        fn a_stand_in_runs_a_checked_root_run() {
            let sandbox = Sandbox::new("ok");
            sandbox.write("root-plan.stdout", "extra/tree 2.3.2-1\n");
            let run = mutation(Stage::RootPlan, plan().plan_step(&own()));
            let mut running = sandbox.exec().start(&run).unwrap();
            assert!(running.take_stdin().is_none(), "stdin is closed");
            let ran = run_to_end(&mut running);
            assert_eq!(ran.status, ExitKind::Code(0));
            assert_eq!(ran.stdout, b"extra/tree 2.3.2-1\n");
            assert!(
                ran.stderr.is_empty(),
                "{:?}",
                String::from_utf8_lossy(&ran.stderr)
            );
            assert_eq!(
                ran.relayed,
                [Relayed::Line {
                    stream: Stream::Stdout,
                    text: "extra/tree 2.3.2-1".to_string(),
                    cut: false,
                }]
            );
            assert!(sandbox.log().contains("-Sup"), "{}", sandbox.log());
        }

        #[test]
        fn a_piped_stdin_is_the_callers() {
            let sandbox = Sandbox::new("ok");
            let run = Mutation::new(
                Stage::RootPlan,
                plan().plan_step(&own()),
                &own(),
                MutationStdin::Pipe,
            )
            .unwrap();
            let mut running = sandbox.exec().start(&run).unwrap();
            assert!(running.take_stdin().is_some());
            assert!(running.take_stdin().is_none(), "taken once");
            assert_eq!(run_to_end(&mut running).status, ExitKind::Code(0));
        }

        #[test]
        fn a_long_line_is_cut_and_marked() {
            let sandbox = Sandbox::new("long-line");
            let run = mutation(Stage::RootPlan, plan().plan_step(&own()));
            let mut running = sandbox.exec().start(&run).unwrap();
            let ran = run_to_end(&mut running);
            assert_eq!(ran.status, ExitKind::Code(0));
            // The caller still reads every byte; only the relay is cut.
            assert_eq!(ran.stdout.len(), 10_001);
            let Relayed::Line { text, cut, .. } = &ran.relayed[0] else {
                panic!("{:?}", ran.relayed);
            };
            assert!(*cut);
            assert_eq!(text.len(), RELAY_LINE_MAX);
            assert!(text.ends_with(RELAY_CUT_MARK));
        }

        #[test]
        fn the_relay_stops_at_its_total() {
            let sandbox = Sandbox::new("flood");
            let run = mutation(Stage::RootPlan, plan().plan_step(&own()));
            let mut running = sandbox
                .exec()
                .start(&run)
                .unwrap()
                .with_relay_caps(4096, 1000);
            let ran = run_to_end(&mut running);
            assert_eq!(ran.status, ExitKind::Code(0));
            assert_eq!(ran.stdout.len(), 200 * 100, "the caller reads everything");
            let lines = ran
                .relayed
                .iter()
                .filter(|line| matches!(line, Relayed::Line { .. }))
                .count();
            assert_eq!(lines, 10, "10 lines of 100 bytes fit in 1000");
            assert_eq!(ran.relayed.last(), Some(&Relayed::Stopped));
            assert_eq!(
                ran.relayed
                    .iter()
                    .filter(|line| **line == Relayed::Stopped)
                    .count(),
                1
            );
        }

        fn slow_download(sandbox: &Sandbox) -> RunningMutation {
            let run = mutation(Stage::Download, plan().download_step(&own()));
            let mut running = sandbox.exec().start(&run).unwrap();
            // The fake says it is waiting, then waits for SIGINT.
            let deadline = Instant::now() + RUN_WAIT;
            loop {
                match running.next(&[], Some(deadline)).unwrap() {
                    MutationEvent::Output { bytes, .. } if bytes.starts_with(b":: Retrieving") => {
                        return running;
                    }
                    MutationEvent::Output { .. } => {}
                    MutationEvent::Deadline => {
                        let _ = running.kill();
                        panic!("the download did not say it waits within {RUN_WAIT:?}, killed")
                    }
                    other => panic!("unexpected {other:?}"),
                }
            }
        }

        fn alive(pid: u32) -> bool {
            std::fs::read_to_string(format!("/proc/{pid}/stat"))
                .is_ok_and(|stat| !stat.contains(") Z "))
        }

        #[test]
        fn cancellation_is_sigint() {
            let sandbox = Sandbox::new("slow");
            let mut running = slow_download(&sandbox);
            let pid = running.pid();
            running.interrupt().unwrap();
            let ran = run_to_end(&mut running);
            assert_eq!(
                ran.status,
                ExitKind::Code(130),
                "pacman's own exit on SIGINT"
            );
            assert!(String::from_utf8_lossy(&ran.stderr).contains("interrupted"));
            drop(running);
            assert!(is_reaped(pid));
        }

        #[test]
        fn a_deadline_returns_and_kills_nothing() {
            let sandbox = Sandbox::new("slow");
            let mut running = slow_download(&sandbox);
            let started = Instant::now();
            let deadline = started + Duration::from_millis(200);
            assert_eq!(
                running.next(&[], Some(deadline)).unwrap(),
                MutationEvent::Deadline
            );
            assert!(started.elapsed() >= Duration::from_millis(200));
            assert!(alive(running.pid()), "still running");
            // Waiting again goes on where it was.
            assert_eq!(
                running.next(&[], Some(Instant::now())).unwrap(),
                MutationEvent::Deadline
            );
            assert!(alive(running.pid()));
            running.interrupt().unwrap();
            assert_eq!(run_to_end(&mut running).status, ExitKind::Code(130));
        }

        #[test]
        fn a_watched_descriptor_comes_before_the_output() {
            use std::io::Write as _;
            let sandbox = Sandbox::new("flood");
            let run = mutation(Stage::RootPlan, plan().plan_step(&own()));
            let mut running = sandbox.exec().start(&run).unwrap();
            let (reader, mut writer) = std::io::pipe().unwrap();
            writer.write_all(b"x").unwrap();
            // Let the flood fill the pipe first.
            std::thread::sleep(Duration::from_millis(100));
            assert_eq!(
                running.next(&[reader.as_fd()], None).unwrap(),
                MutationEvent::Ready(0)
            );
            assert_eq!(run_to_end(&mut running).status, ExitKind::Code(0));
        }

        #[test]
        fn dropping_a_run_interrupts_and_reaps_it() {
            let sandbox = Sandbox::new("slow");
            let running = slow_download(&sandbox);
            let pid = running.pid();
            drop(running);
            assert!(is_reaped(pid));
        }

        /// A store started with `SIGINT`, `SIGQUIT`, `SIGHUP` and `SIGTERM`
        /// ignored still interrupts pacman: its child gets them back at
        /// their default action, and the store keeps its own.
        #[test]
        fn a_store_started_with_sigint_ignored_still_interrupts_pacman() {
            run_with_signals_ignored("process::tests::mutations::sigint_ignored_child");
        }

        /// Run alone in [`run_with_signals_ignored`]'s child, never on its
        /// own. Every wait is bounded.
        #[test]
        #[ignore = "run by run_with_signals_ignored"]
        fn sigint_ignored_child() {
            assert_started_with_signals_ignored();
            // A program that leaves its signals alone, through the one
            // place every call, query and mutation starts.
            let sleep = spawn(
                Path::new("/usr/bin/sleep"),
                Program::Pacman,
                ["60"],
                Stdio::null(),
                None,
                false,
                false,
            )
            .unwrap();
            assert_eq!(
                ignored_signals(sleep.running.child.id()) & STARTED_IGNORED,
                0,
                "the child got them ignored"
            );
            own_signals_untouched();
            // Killed and reaped.
            drop(sleep);
            let sandbox = Sandbox::new("slow");
            let run = mutation(Stage::Download, plan().download_step(&own()));
            let mut running = sandbox.exec().start(&run).unwrap();
            let pid = running.pid();
            let deadline = Instant::now() + Duration::from_secs(30);
            let (mut stdout, mut said) = (Vec::new(), Vec::new());
            // Until the fake says it waits for SIGINT.
            while !stdout.starts_with(b":: Retrieving") {
                match running.next(&[], Some(deadline)).unwrap() {
                    MutationEvent::Output { stream, bytes, .. } => {
                        if stream == Stream::Stdout {
                            stdout.extend(&bytes);
                        }
                        said.extend(bytes);
                    }
                    other => panic!("{other:?}: {}", String::from_utf8_lossy(&said)),
                }
            }
            assert_eq!(
                ignored_signals(pid) & STARTED_IGNORED & !BASH_IGNORES,
                0,
                "pacman got them ignored"
            );
            running.interrupt().unwrap();
            let status = loop {
                match running.next(&[], Some(deadline)).unwrap() {
                    MutationEvent::Output { .. } => {}
                    MutationEvent::Finished { status, .. } => break status,
                    MutationEvent::Deadline => panic!("SIGINT did not end pacman"),
                    other => panic!("unexpected {other:?}"),
                }
            };
            assert_eq!(status, ExitKind::Code(130), "pacman's own exit on SIGINT");
            drop(running);
            assert!(is_reaped(pid));
        }

        #[test]
        fn the_relay_cleans_and_bounds_each_line() {
            let mut relay = Relay::with_caps(8, 1 << 20);
            let out = relay.push(Stream::Stderr, b"a\x1b[31mred\x1b[0m\r\n\x07b\x00c\tz\n");
            assert_eq!(
                out,
                [
                    Relayed::Line {
                        stream: Stream::Stderr,
                        text: "ared".to_string(),
                        cut: false
                    },
                    Relayed::Line {
                        stream: Stream::Stderr,
                        text: "bc\tz".to_string(),
                        cut: false
                    },
                ]
            );
            // Cut on a character boundary, mark included in the bound.
            let out = relay.push(Stream::Stdout, "ééééé\n".as_bytes());
            let Relayed::Line { text, cut, .. } = &out[0] else {
                panic!()
            };
            assert!(*cut);
            assert!(text.len() <= 8, "{text}");
            assert_eq!(text, "éé\u{2026}");
            // A line split across reads, and the unfinished one at the end.
            assert!(relay.push(Stream::Stdout, b"par").is_empty());
            assert_eq!(relay.push(Stream::Stderr, b"x\n").len(), 1);
            let out = relay.push(Stream::Stdout, b"t\nend");
            assert!(matches!(&out[..], [Relayed::Line { text, .. }] if text == "part"));
            assert!(matches!(&relay.finish()[..], [Relayed::Line { text, .. }] if text == "end"));
            // Replaced invalid bytes are held to the bound too.
            let out = relay.push(Stream::Stdout, b"\xff\xff\xff\xff\n");
            assert!(matches!(&out[..], [Relayed::Line { text, cut: true, .. }] if text.len() <= 8));
            // An OSC title is dropped whole.
            let out = relay.push(Stream::Stdout, b"\x1b]0;title\x07ok\n");
            assert!(matches!(&out[..], [Relayed::Line { text, .. }] if text == "ok"));
        }
    }

    /// The root helper's execution point ([`start_helper`]): what it
    /// refuses before anything starts, and, through `fake-pkexec` and the
    /// helpers built here (debug builds: `fake-pkexec` refuses a release
    /// helper), how it starts, reads, interrupts and ends one. Never the
    /// real pkexec.
    mod helper_process {
        use super::*;
        use crate::elevation::{Elevation, ENTRY_DIR};
        #[cfg(debug_assertions)]
        use crate::test_support::child::Deadline;
        use crate::test_support::{fixtures_dir, Scratch};

        fn entry(family: Family) -> OsString {
            entry_point(family).into_os_string()
        }

        fn pkexec_launch(argv: &[&OsStr]) -> Launch {
            Launch::unchecked(argv.iter().map(|arg| arg.to_os_string()).collect(), None)
        }

        fn refusal(launch: &Launch) -> String {
            match start_helper(launch) {
                Err(ExecError::Refused(why)) => why,
                other => panic!("not refused: {other:?}"),
            }
        }

        #[test]
        fn a_test_build_never_starts_the_real_pkexec() {
            for family in RUNNER_FAMILIES.into_iter().chain(AUR_RUNNER_FAMILIES) {
                let launch = pkexec_launch(&[OsStr::new(PKEXEC), &entry(family)]);
                assert_eq!(refusal(&launch), "a test never starts the real pkexec");
            }
            // Outside a test, the switch decides.
            assert_eq!(
                pkexec_turned_on(false),
                Err(ExecError::Refused(
                    "this build does not start the root helper".to_string()
                ))
            );
            assert_eq!(pkexec_turned_on(true), Ok(()));
            // A debug build turns pkexec on, as the package; a release one
            // only with the `pkexec` feature.
            #[cfg(debug_assertions)]
            const {
                assert!(PKEXEC_TURNED_ON)
            };
            #[cfg(not(debug_assertions))]
            assert_eq!(PKEXEC_TURNED_ON, cfg!(feature = "pkexec"));
        }

        #[test]
        fn an_argv_off_the_table_is_refused() {
            let install = entry(Family::Install);
            let pkexec = OsStr::new(PKEXEC);
            let off_table: [&[&OsStr]; 8] = [
                &[pkexec],
                &[pkexec, &install, OsStr::new("--user")],
                &[pkexec, OsStr::new("/usr/bin/sh"), &install],
                &[pkexec, OsStr::new("hyprnux-store-helper-install")],
                &[
                    pkexec,
                    OsStr::new(
                        "/usr/lib/hyprnux-store/../hyprnux-store/hyprnux-store-helper-install",
                    ),
                ],
                &[
                    pkexec,
                    OsStr::new("/usr/lib/hyprnux-store/hyprnux-store-helper-installx"),
                ],
                &[pkexec, OsStr::new(ENTRY_DIR)],
                &[],
            ];
            for argv in off_table {
                let why = refusal(&pkexec_launch(argv));
                assert_ne!(why, "a test never starts the real pkexec", "{argv:?}");
            }
            // Another program than pkexec, on a table's entry point.
            for program in ["/usr/bin/sudo", "/usr/bin/run0", "pkexec", "/bin/pkexec"] {
                let why = refusal(&pkexec_launch(&[OsStr::new(program), &install]));
                assert_eq!(why, format!("not pkexec: {program}"));
            }
        }

        /// `maintain` is not shipped (`docs/privileged-helper.md`
        /// section 4): its path is refused as any other the store does not run.
        #[test]
        fn maintain_is_not_a_runner_family() {
            assert!(!RUNNER_FAMILIES.contains(&Family::Maintain));
            assert!(!AUR_RUNNER_FAMILIES.contains(&Family::Maintain));
            let maintain = entry(Family::Maintain);
            let refused = format!("not an entry point the store runs: {maintain:?}");
            let why = refusal(&pkexec_launch(&[OsStr::new(PKEXEC), &maintain]));
            assert_eq!(why, refused);
            // Through a checked stand-in launch too: refused before it starts.
            let sandbox = Sandbox::new();
            let launch = sandbox.launch(Family::Maintain, "record-launch");
            assert_eq!(refusal(&launch), refused);
            assert!(!sandbox.at("fake/launch").exists());
        }

        #[test]
        fn a_stand_in_that_fails_its_check_is_refused_never_pkexec() {
            let sandbox = Sandbox::new();
            let install = entry(Family::Install);
            let missing = sandbox.scratch.path().join("no-fake-pkexec");
            for program in [
                missing.as_os_str(),
                OsStr::new(PKEXEC),
                OsStr::new("fake-pkexec"),
            ] {
                let launch = Launch::unchecked(
                    vec![program.to_os_string(), install.clone()],
                    Some(sandbox.base()),
                );
                let why = refusal(&launch);
                assert!(why.starts_with("pkexec's stand-in "), "{why}");
            }
            // A stand-in's launch whose argv is off the table.
            let launch = Launch::unchecked(
                vec![
                    fixtures_dir().join("fake-pkexec").into_os_string(),
                    install.clone(),
                    "--extra".into(),
                ],
                Some(sandbox.base()),
            )
            .with_fake("FAKE_PKEXEC_MODE", "record-launch");
            refusal(&launch);
            let launch = Launch::unchecked(
                vec![
                    fixtures_dir().join("fake-pkexec").into_os_string(),
                    "/usr/lib/hyprnux-store/./hyprnux-store-helper-install".into(),
                ],
                Some(sandbox.base()),
            )
            .with_fake("FAKE_PKEXEC_MODE", "record-launch");
            refusal(&launch);
            assert!(!sandbox.at("fake/launch").exists());
        }

        #[test]
        fn interrupt_verdict_eperm_is_too_late() {
            for (sent, verdict) in [
                (Ok(()), Interrupt::Sent),
                (Err(Errno::PERM), Interrupt::TooLate),
                (Err(Errno::SRCH), Interrupt::Gone),
                (Err(Errno::INVAL), Interrupt::TooLate),
            ] {
                assert_eq!(interrupt_verdict(sent), verdict, "{sent:?}");
            }
        }

        #[test]
        fn stdout_lines_are_bounded() {
            let mut queue = VecDeque::new();
            // A line of exactly the bound passes, split across reads.
            let mut lines = StdoutLines::new(4, 100);
            lines.push(b"ab", &mut queue);
            lines.push(b"cd\nef\n", &mut queue);
            lines.finish(&mut queue);
            assert_eq!(
                Vec::from(std::mem::take(&mut queue)),
                [
                    HelperEvent::Line(b"abcd".to_vec()),
                    HelperEvent::Line(b"ef".to_vec())
                ]
            );
            // One byte over, even before its newline: one break, then nothing.
            let mut lines = StdoutLines::new(4, 100);
            lines.push(b"abcde", &mut queue);
            lines.push(b"\nok\n", &mut queue);
            lines.finish(&mut queue);
            assert_eq!(
                Vec::from(std::mem::take(&mut queue)),
                [HelperEvent::Broken(Broken::LineTooLong)]
            );
            let mut lines = StdoutLines::new(4, 100);
            lines.push(b"ok\nabcde\n", &mut queue);
            assert_eq!(
                Vec::from(std::mem::take(&mut queue)),
                [
                    HelperEvent::Line(b"ok".to_vec()),
                    HelperEvent::Broken(Broken::LineTooLong)
                ]
            );
            // The total, its bytes counted before any line of the read that
            // passes it, and each line's slot.
            let mut lines = StdoutLines::new(100, 2 * (3 + LINE_SLOT));
            lines.push(b"ab\n", &mut queue);
            lines.push(b"cd\n", &mut queue);
            lines.push(b"e\n", &mut queue);
            lines.push(b"f\n", &mut queue);
            assert_eq!(
                Vec::from(std::mem::take(&mut queue)),
                [
                    HelperEvent::Line(b"ab".to_vec()),
                    HelperEvent::Line(b"cd".to_vec()),
                    HelperEvent::Broken(Broken::TooMuchOutput)
                ]
            );
            // A read past the total breaks at once, its line unfinished.
            let mut lines = StdoutLines::new(100, 10);
            lines.push(b"abcdefghijk", &mut queue);
            assert_eq!(
                Vec::from(std::mem::take(&mut queue)),
                [HelperEvent::Broken(Broken::TooMuchOutput)]
            );
            // Empty lines cost their slots: they cannot fill the queue
            // past the total. 100 bytes, room for ten slots.
            let mut lines = StdoutLines::new(100, 100 + 10 * LINE_SLOT);
            lines.push(&[b'\n'; 100], &mut queue);
            let mut wanted = vec![HelperEvent::Line(Vec::new()); 10];
            wanted.push(HelperEvent::Broken(Broken::TooMuchOutput));
            assert_eq!(Vec::from(std::mem::take(&mut queue)), wanted);
            // An unfinished line at the end.
            let mut lines = StdoutLines::new(100, 100);
            lines.push(b"ab\ncd", &mut queue);
            lines.finish(&mut queue);
            assert_eq!(
                Vec::from(queue),
                [
                    HelperEvent::Line(b"ab".to_vec()),
                    HelperEvent::Broken(Broken::UnfinishedLine)
                ]
            );
            assert_eq!(HELPER_LINE_MAX, 1024 * 1024);
            assert_eq!(HELPER_STDOUT_MAX, 64 * 1024 * 1024);
            assert_eq!(HELPER_STDERR_KEPT, 64 * 1024);
        }

        /// A sandbox for `fake-pkexec`: `root/` with the seven program
        /// stand-ins it requires (hard links, see `mutations::place`) and the
        /// scenario folder.
        struct Sandbox {
            scratch: Scratch,
        }

        impl Sandbox {
            fn new() -> Self {
                let scratch = Scratch::new("helper-process");
                let base = scratch.path().join("root");
                std::fs::create_dir_all(base.join("usr/bin")).unwrap();
                std::fs::create_dir_all(base.join("fake")).unwrap();
                for (fake, program) in [
                    ("fake-pacman", "pacman"),
                    ("fake-pacman-conf", "pacman-conf"),
                    ("fake-systemd-run", "systemd-run"),
                    ("fake-systemd-inhibit", "systemd-inhibit"),
                ] {
                    crate::test_support::place_fixture(
                        fixtures_dir().join(fake),
                        base.join("usr/bin").join(program),
                    );
                }
                std::fs::create_dir_all(base.join("usr/share/libalpm/scripts")).unwrap();
                for (fake, path) in [
                    ("fake-pacman-key", "usr/bin/pacman-key"),
                    ("fake-gpg", "usr/bin/gpg"),
                    (
                        "fake-hyprnux-keyring-check",
                        "usr/share/libalpm/scripts/hyprnux-keyring-check",
                    ),
                ] {
                    crate::test_support::place_fixture(fixtures_dir().join(fake), base.join(path));
                }
                Self { scratch }
            }

            fn base(&self) -> PathBuf {
                self.scratch.path().join("root")
            }

            fn at(&self, path: &str) -> PathBuf {
                self.base().join(path)
            }

            /// `family`'s launch through `fake-pkexec` in `mode`, as the app
            /// makes it ([`Elevation::launch`]), with the built helpers.
            fn launch(&self, family: Family, mode: &str) -> Launch {
                Elevation::stand_in(fixtures_dir().join("fake-pkexec"), self.base())
                    .unwrap()
                    .launch(family)
                    .unwrap()
                    .with_fake("FAKE_PKEXEC_HELPERS", helpers())
                    .with_fake("FAKE_PKEXEC_MODE", mode)
            }

            #[cfg(debug_assertions)]
            fn start(&self, family: Family, mode: &str) -> HelperProcess {
                start_helper(&self.launch(family, mode)).unwrap()
            }

            /// Makes `fake/<name>` a FIFO.
            #[cfg(debug_assertions)]
            fn fifo(&self, name: &str) {
                rustix::fs::mknodat(
                    rustix::fs::CWD,
                    self.at("fake").join(name),
                    rustix::fs::FileType::Fifo,
                    rustix::fs::Mode::from_raw_mode(0o600),
                    0,
                )
                .unwrap();
            }

            /// `fake/launch` (`record-launch`), its lines under `key=`.
            #[cfg(debug_assertions)]
            fn recorded(&self, key: &str) -> Vec<String> {
                let prefix = format!("{key}=");
                std::fs::read_to_string(self.at("fake/launch"))
                    .unwrap()
                    .lines()
                    .filter_map(|line| line.strip_prefix(&prefix).map(str::to_string))
                    .collect()
            }
        }

        /// The helpers cargo built for this test binary
        /// (`target/<profile>/`): the crate's whole `cargo test` builds
        /// them.
        fn helpers() -> PathBuf {
            let exe = std::env::current_exe().unwrap();
            // `target/<profile>/`: the binary sits in its `deps/` up to cargo 1.99,
            // in its `build/<package>/<hash>/deps/` from 1.100.
            let dir = exe
                .ancestors()
                .skip(1)
                .find(|dir| dir.join("hyprnux-store-helper-install").is_file());
            assert!(
                dir.is_some(),
                "no helper built in any folder above {}",
                exe.display()
            );
            dir.unwrap().to_owned()
        }

        /// How long a test waits for the stand-in helper's words or its
        /// end: past it, the test fails saying so instead of hanging.
        #[cfg(debug_assertions)]
        const HELPER_WAIT: Duration = Duration::from_secs(60);

        /// [`HelperProcess::next`] with no cancel, before `deadline`: past
        /// it, the test fails.
        #[cfg(debug_assertions)]
        fn next_before(helper: &mut HelperProcess, deadline: &Deadline) -> HelperEvent {
            match helper.next_watching(&[deadline.fd()]).unwrap() {
                HelperEvent::CancelRequested => {
                    panic!("the helper said nothing more within {:?}", deadline.bound())
                }
                event => event,
            }
        }

        /// [`next_before`] a deadline of its own.
        #[cfg(debug_assertions)]
        fn next_within(helper: &mut HelperProcess) -> HelperEvent {
            next_before(helper, &Deadline::after(HELPER_WAIT))
        }

        /// Every event up to the process's end, and that end, within
        /// [`HELPER_WAIT`].
        #[cfg(debug_assertions)]
        fn until_exit(helper: &mut HelperProcess) -> (Vec<HelperEvent>, ExitKind) {
            let deadline = Deadline::after(HELPER_WAIT);
            let mut events = Vec::new();
            loop {
                match next_before(helper, &deadline) {
                    HelperEvent::Exited(status) => return (events, status),
                    event => events.push(event),
                }
            }
        }

        /// The first stdout line, the helper's `hello`; stderr skipped.
        #[cfg(debug_assertions)]
        fn hello(helper: &mut HelperProcess) {
            let deadline = Deadline::after(HELPER_WAIT);
            loop {
                match next_before(helper, &deadline) {
                    HelperEvent::Line(line) => {
                        assert!(line.starts_with(br#"{"t":"hello","#), "{line:?}");
                        return;
                    }
                    HelperEvent::Stderr(_) => {}
                    other => panic!("{other:?}"),
                }
            }
        }

        #[cfg(debug_assertions)]
        #[test]
        fn the_argv_is_pkexec_and_the_entry_point_only() {
            for family in RUNNER_FAMILIES {
                let sandbox = Sandbox::new();
                let mut helper = sandbox.start(family, "record-launch");
                hello(&mut helper);
                helper.authorized();
                let fake = fixtures_dir().join("fake-pkexec");
                assert_eq!(
                    sandbox.recorded("arg"),
                    [
                        fake.to_str().unwrap(),
                        entry_point(family).to_str().unwrap()
                    ]
                );
                assert_eq!(helper.end().unwrap(), ExitKind::Code(8));
            }
        }

        #[cfg(debug_assertions)]
        #[test]
        fn the_helper_gets_only_the_whitelisted_environment() {
            assert!(
                std::env::var_os("PATH").is_some(),
                "the test has an environment"
            );
            let sandbox = Sandbox::new();
            let mut helper = sandbox.start(Family::Update, "record-launch");
            hello(&mut helper);
            helper.authorized();
            drop(helper);
            let mut env = sandbox.recorded("env");
            env.sort();
            let mut wanted = vec![
                format!("FAKE_PKEXEC_HELPERS={}", helpers().display()),
                "FAKE_PKEXEC_MODE=record-launch".to_string(),
                format!("HYPRNUX_STORE_ROOT={}", sandbox.base().display()),
                "LC_ALL=C".to_string(),
                "PATH=/usr/bin".to_string(),
            ];
            wanted.sort();
            assert_eq!(env, wanted);
        }

        /// Starts the helper in `record-launch` mode and checks the
        /// descriptors it recorded: 0, 1 and 2 (pipes) and bash's own on its
        /// script, close-on-exec, which bash opens after `exec`; nothing
        /// else. Returns the recorded descriptor numbers.
        #[cfg(debug_assertions)]
        fn assert_only_three_descriptors(sandbox: &Sandbox, family: Family) {
            let mut helper = sandbox.start(family, "record-launch");
            hello(&mut helper);
            helper.authorized();
            drop(helper);
            let fake = fixtures_dir().join("fake-pkexec");
            let mut standard = Vec::new();
            for line in sandbox.recorded("fd") {
                let (fd, target) = line.split_once(' ').unwrap();
                if ["0", "1", "2"].contains(&fd) {
                    assert!(target.starts_with("pipe:["), "{line}");
                    standard.push(fd.to_string());
                } else {
                    // bash's own descriptor on its script, close-on-exec.
                    assert_eq!(Path::new(target), fake, "{line}");
                }
            }
            standard.sort();
            assert_eq!(standard, ["0", "1", "2"]);
        }

        #[cfg(debug_assertions)]
        #[test]
        fn the_child_has_only_three_descriptors() {
            assert_only_three_descriptors(&Sandbox::new(), Family::Remove);
        }

        /// What Mesa does while a window is drawn: a file opened without
        /// close-on-exec, held across the start. The leak is opened here,
        /// not by a race.
        #[cfg(debug_assertions)]
        #[test]
        fn a_descriptor_left_open_without_cloexec_never_reaches_the_helper() {
            for family in RUNNER_FAMILIES.into_iter().chain(AUR_RUNNER_FAMILIES) {
                let leaks = super::child_descriptors::leaks();
                assert_only_three_descriptors(&Sandbox::new(), family);
                drop(leaks);
            }
        }

        /// The same where the kernel has no `close_range`.
        #[cfg(debug_assertions)]
        #[test]
        fn the_fallback_keeps_the_helper_to_three_descriptors_too() {
            let _no_close_range = super::child_descriptors::NoCloseRange::set();
            let leaks = super::child_descriptors::leaks();
            assert_only_three_descriptors(&Sandbox::new(), Family::Update);
            drop(leaks);
        }

        #[cfg(debug_assertions)]
        #[test]
        fn the_child_has_no_controlling_terminal() {
            let sandbox = Sandbox::new();
            let mut helper = sandbox.start(Family::Install, "record-launch");
            let pid = helper.pid();
            hello(&mut helper);
            helper.authorized();
            drop(helper);
            let stat = sandbox.recorded("stat").concat();
            // pid (comm) state ppid pgrp session tty_nr ...
            let after = &stat[stat.rfind(')').unwrap() + 2..];
            let fields: Vec<&str> = after.split(' ').collect();
            assert_eq!(stat.split(' ').next().unwrap(), pid.to_string());
            assert_eq!(fields[2], pid.to_string(), "its own group: {stat}");
            assert_eq!(fields[3], pid.to_string(), "its own session: {stat}");
            assert_eq!(fields[4], "0", "no terminal: {stat}");
        }

        #[cfg(debug_assertions)]
        #[test]
        fn drop_closes_stdin_and_waits_never_kills() {
            // Ended: stdin closed, the helper reads that as a cancel (8).
            let sandbox = Sandbox::new();
            let mut helper = sandbox.start(Family::Install, "slow");
            hello(&mut helper);
            helper.authorized();
            assert_eq!(
                helper
                    .write_line(b"{\"t\":\"hello\",\"protocol\":2}\n")
                    .unwrap(),
                Written::Sent
            );
            assert_eq!(helper.end().unwrap(), ExitKind::Code(8));
            // Dropped: the same, and waited for before the drop returns.
            let mut helper = sandbox.start(Family::Install, "slow");
            let pid = helper.pid();
            hello(&mut helper);
            helper.authorized();
            drop(helper);
            assert!(is_reaped(pid));
            // Dropped while pkexec waits for the password: interrupted, then
            // waited for.
            sandbox.fifo("password.gate");
            let mut helper = sandbox.start(Family::Install, "password-gate");
            let pid = helper.pid();
            assert!(matches!(next_within(&mut helper), HelperEvent::Stderr(_)));
            drop(helper);
            assert!(is_reaped(pid));
        }

        #[cfg(debug_assertions)]
        #[test]
        fn a_written_line_is_one_line() {
            let sandbox = Sandbox::new();
            let mut helper = sandbox.start(Family::Install, "slow");
            hello(&mut helper);
            helper.authorized();
            for line in [&b""[..], b"{}", b"{}\n{}\n", b"\n\n"] {
                assert!(
                    matches!(helper.write_line(line), Err(ExecError::Refused(_))),
                    "{line:?}"
                );
            }
            helper.close_stdin();
            assert_eq!(helper.write_line(b"{}\n").unwrap(), Written::Gone);
            let (events, status) = until_exit(&mut helper);
            assert_eq!(status, ExitKind::Code(8), "{events:?}");
        }

        #[cfg(debug_assertions)]
        #[test]
        fn more_bytes_than_a_recipe_are_refused_before_any_is_written() {
            let sandbox = Sandbox::new();
            let mut helper = sandbox.start(Family::Build, "flood");
            let too_many = vec![b'x'; HELPER_BYTES_MAX as usize + 1];
            assert!(matches!(
                helper.write_bytes(&too_many),
                Err(ExecError::Refused(_))
            ));
            helper.close_stdin();
            let (events, status) = until_exit(&mut helper);
            let (stdout, _, _) = by_stream(events);
            assert_eq!(stdout.last().unwrap(), "fake-pkexec: read 0 bytes");
            assert_eq!(status, ExitKind::Code(0));
        }

        /// Bytes of every value, newlines among them and none at the end,
        /// more than a pipe holds: all of them reach the helper, which
        /// floods its own output meanwhile (`flood`).
        #[cfg(debug_assertions)]
        #[test]
        fn arbitrary_bytes_go_through_as_they_are() {
            let (done, ended) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let sandbox = Sandbox::new();
                let mut helper = sandbox.start(Family::Build, "flood");
                let bytes: Vec<u8> = (0..HELPER_BYTES_MAX / 4).map(|n| (n * 7) as u8).collect();
                assert_ne!(bytes.last(), Some(&b'\n'));
                assert_eq!(helper.write_bytes(&bytes).unwrap(), Written::Sent);
                helper.close_stdin();
                let _ = done.send((bytes.len(), until_exit(&mut helper)));
            });
            let (sent, (events, status)) = ended
                .recv_timeout(Duration::from_secs(60))
                .expect("write_bytes and the helper deadlocked (60 s)");
            let (stdout, _, _) = by_stream(events);
            assert_eq!(
                stdout.last().unwrap(),
                &format!("fake-pkexec: read {sent} bytes")
            );
            assert_eq!(status, ExitKind::Code(0));
        }

        /// The lines of each stream `fake-pkexec` prints in `flood` mode.
        #[cfg(debug_assertions)]
        const FLOOD_LINES: usize = 16384;

        /// The request written in `flood` mode: 1 MiB and its newline,
        /// sixteen pipe buffers.
        #[cfg(debug_assertions)]
        const FLOOD_REQUEST: usize = 1024 * 1024 + 1;

        /// Line `number` of the flood's `tag` stream (`out`, `err`): 63
        /// bytes, its newline not counted.
        #[cfg(debug_assertions)]
        fn flood_line(tag: &str, number: usize) -> String {
            format!("{tag} {number:06} {}", "x".repeat(52))
        }

        /// `fake-pkexec` in `flood` mode, its bounds `caps`: the flood's
        /// request written with [`HelperProcess::write_line`] while it
        /// prints 1 MiB on stdout and 1 MiB on stderr before it reads
        /// anything, then every event up to the end. In a thread, joined
        /// with the test's own deadline (never the code's): a write that
        /// does not read the helper meanwhile deadlocks with it.
        #[cfg(debug_assertions)]
        fn flood(caps: (usize, u64, u64)) -> (Vec<HelperEvent>, ExitKind) {
            let (done, ended) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let sandbox = Sandbox::new();
                let (line_max, total_max, stderr_kept) = caps;
                let mut helper = sandbox.start(Family::Install, "flood").with_caps(
                    line_max,
                    total_max,
                    stderr_kept,
                );
                let mut request = vec![b'x'; FLOOD_REQUEST - 1];
                request.push(b'\n');
                assert_eq!(helper.write_line(&request).unwrap(), Written::Sent);
                helper.close_stdin();
                let (events, status) = until_exit(&mut helper);
                // The end comes once.
                assert!(matches!(helper.next(None), Err(ExecError::Refused(_))));
                let _ = done.send((events, status));
            });
            match ended.recv_timeout(Duration::from_secs(60)) {
                Ok(ended) => ended,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    panic!("write_line and the helper deadlocked (60 s)")
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    panic!("the flood's thread failed")
                }
            }
        }

        /// `events`' stdout lines and its stderr lines, apart (the order
        /// between the two streams is not defined), and whatever else.
        #[cfg(debug_assertions)]
        fn by_stream(events: Vec<HelperEvent>) -> (Vec<String>, Vec<String>, Vec<HelperEvent>) {
            let (mut stdout, mut stderr, mut other) = (Vec::new(), Vec::new(), Vec::new());
            for event in events {
                match event {
                    HelperEvent::Line(line) => stdout.push(String::from_utf8(line).unwrap()),
                    HelperEvent::Stderr(text) => stderr.push(text),
                    event => other.push(event),
                }
            }
            (stdout, stderr, other)
        }

        #[cfg(debug_assertions)]
        #[test]
        fn a_long_write_reads_the_helper_meanwhile() {
            let (events, status) = flood((HELPER_LINE_MAX, HELPER_STDOUT_MAX, HELPER_STDERR_KEPT));
            let (stdout, stderr, other) = by_stream(events);
            // Every stdout line, in order, then the request read whole.
            let mut wanted: Vec<String> = (1..=FLOOD_LINES).map(|n| flood_line("out", n)).collect();
            wanted.push(format!("fake-pkexec: read {FLOOD_REQUEST} bytes"));
            assert!(stdout == wanted, "{} stdout lines", stdout.len());
            // stderr in order up to what is kept (64 bytes a line), then
            // nothing.
            let kept = (HELPER_STDERR_KEPT / 64) as usize;
            let wanted: Vec<String> = (1..=kept).map(|n| flood_line("err", n)).collect();
            assert!(stderr == wanted, "{} stderr lines", stderr.len());
            assert_eq!(other, []);
            assert_eq!(status, ExitKind::Code(0));
        }

        #[cfg(debug_assertions)]
        #[test]
        fn what_a_write_reads_keeps_the_bounds() {
            let total_max = 256 * 1024;
            let (events, status) = flood((HELPER_LINE_MAX, total_max, 4096));
            let (stdout, stderr, other) = by_stream(events);
            // The first lines in order, within the total (each line's bytes
            // and its queue slot), then one break and nothing more.
            let count = stdout.len();
            assert!(count > 0 && count < FLOOD_LINES, "{count} stdout lines");
            let cost = 64 + std::mem::size_of::<HelperEvent>() as u64;
            assert!(count as u64 * cost <= total_max, "{count} stdout lines");
            let wanted: Vec<String> = (1..=count).map(|n| flood_line("out", n)).collect();
            assert!(stdout == wanted);
            assert_eq!(other, [HelperEvent::Broken(Broken::TooMuchOutput)]);
            let wanted: Vec<String> = (1..=4096 / 64).map(|n| flood_line("err", n)).collect();
            assert!(stderr == wanted, "{} stderr lines", stderr.len());
            assert_eq!(status, ExitKind::Code(0));
        }

        #[cfg(debug_assertions)]
        #[test]
        fn a_stdout_line_over_the_bound_is_a_protocol_end() {
            let sandbox = Sandbox::new();
            let mut helper = sandbox.start(Family::Install, "slow").with_caps(
                16,
                HELPER_STDOUT_MAX,
                HELPER_STDERR_KEPT,
            );
            let deadline = Deadline::after(HELPER_WAIT);
            let (first, rest) = loop {
                match next_before(&mut helper, &deadline) {
                    HelperEvent::Stderr(_) => {}
                    event => {
                        helper.authorized();
                        helper.close_stdin();
                        break (event, until_exit(&mut helper));
                    }
                }
            };
            assert_eq!(first, HelperEvent::Broken(Broken::LineTooLong));
            // Read to the end and dropped: the cancel line never shows.
            let (events, status) = rest;
            assert!(
                events
                    .iter()
                    .all(|event| matches!(event, HelperEvent::Stderr(_))),
                "{events:?}"
            );
            assert_eq!(status, ExitKind::Code(8));
        }

        #[cfg(debug_assertions)]
        #[test]
        fn stdout_total_is_bounded() {
            let sandbox = Sandbox::new();
            let mut helper = sandbox.start(Family::Install, "slow").with_caps(
                HELPER_LINE_MAX,
                20,
                HELPER_STDERR_KEPT,
            );
            let deadline = Deadline::after(HELPER_WAIT);
            let first = loop {
                match next_before(&mut helper, &deadline) {
                    HelperEvent::Stderr(_) => {}
                    event => break event,
                }
            };
            assert_eq!(first, HelperEvent::Broken(Broken::TooMuchOutput));
            helper.authorized();
            helper.close_stdin();
            let (events, status) = until_exit(&mut helper);
            assert!(
                events
                    .iter()
                    .all(|event| matches!(event, HelperEvent::Stderr(_))),
                "{events:?}"
            );
            assert_eq!(status, ExitKind::Code(8));
        }

        #[cfg(debug_assertions)]
        #[test]
        fn stderr_is_bounded_and_cleaned() {
            let sandbox = Sandbox::new();
            // fake-pkexec refuses an unknown mode, naming it on stderr.
            let mode = "bad\u{1b}[31mred\u{7}\u{1b}]0;title\u{7}";
            let launch = sandbox.launch(Family::Install, mode);
            let mut helper = start_helper(&launch).unwrap();
            let (events, status) = until_exit(&mut helper);
            assert_eq!(
                events,
                [HelperEvent::Stderr(
                    "fake-pkexec: refused: unknown mode badred".to_string()
                )]
            );
            assert_eq!(status, ExitKind::Code(125));
            // Past the bound, nothing more is kept, and the end still comes.
            let mut helper =
                start_helper(&launch)
                    .unwrap()
                    .with_caps(HELPER_LINE_MAX, HELPER_STDOUT_MAX, 16);
            let (events, status) = until_exit(&mut helper);
            assert_eq!(events, []);
            assert_eq!(status, ExitKind::Code(125));
            // A long line is cut to the relay's line bound.
            let long = "x".repeat(2 * RELAY_LINE_MAX);
            let mut helper = start_helper(&sandbox.launch(Family::Install, &long)).unwrap();
            let (events, _) = until_exit(&mut helper);
            let [HelperEvent::Stderr(text)] = &events[..] else {
                panic!("{events:?}")
            };
            assert!(text.len() <= RELAY_LINE_MAX && text.ends_with(RELAY_CUT_MARK));
        }

        #[cfg(debug_assertions)]
        #[test]
        fn interrupt_while_pending_ends_pkexec() {
            let sandbox = Sandbox::new();
            sandbox.fifo("password.gate");
            let mut helper = sandbox.start(Family::Update, "password-gate");
            assert_eq!(
                next_within(&mut helper),
                HelperEvent::Stderr("fake-pkexec: waiting at the password gate".to_string())
            );
            // The caller's cancel descriptor wakes the wait, nothing done.
            // Close-on-exec, as every descriptor of the store: a test
            // starting a child meanwhile would hand it this pipe.
            let (read, write) = rustix::pipe::pipe_with(rustix::pipe::PipeFlags::CLOEXEC).unwrap();
            rustix::io::write(&write, b"x").unwrap();
            assert_eq!(
                helper.next(Some(read.as_fd())).unwrap(),
                HelperEvent::CancelRequested
            );
            // So does any of the descriptors `next_watching` is given.
            let (idle, _keep) = rustix::pipe::pipe_with(rustix::pipe::PipeFlags::CLOEXEC).unwrap();
            assert_eq!(
                helper.next_watching(&[idle.as_fd(), read.as_fd()]).unwrap(),
                HelperEvent::CancelRequested
            );
            assert_eq!(helper.interrupt(), Interrupt::Sent);
            let (events, status) = until_exit(&mut helper);
            assert_eq!(events, []);
            assert_eq!(status, ExitKind::Signal(2));
            assert_eq!(helper.interrupt(), Interrupt::Gone);
        }

        /// A store started with `SIGINT`, `SIGQUIT`, `SIGHUP` and `SIGTERM`
        /// ignored still ends pkexec at its password prompt: pkexec gets
        /// them back at their default action, and the store keeps its own.
        #[cfg(debug_assertions)]
        #[test]
        fn a_store_started_with_sigint_ignored_still_interrupts_pkexec() {
            run_with_signals_ignored("process::tests::helper_process::sigint_ignored_child");
        }

        /// Run alone in [`run_with_signals_ignored`]'s child, which bounds
        /// it, never on its own.
        #[cfg(debug_assertions)]
        #[test]
        #[ignore = "run by run_with_signals_ignored"]
        fn sigint_ignored_child() {
            assert_started_with_signals_ignored();
            let sandbox = Sandbox::new();
            sandbox.fifo("password.gate");
            let mut helper = sandbox.start(Family::Update, "password-gate");
            assert_eq!(
                next_within(&mut helper),
                HelperEvent::Stderr("fake-pkexec: waiting at the password gate".to_string())
            );
            assert_eq!(
                ignored_signals(helper.pid()) & STARTED_IGNORED & !BASH_IGNORES,
                0,
                "pkexec got them ignored"
            );
            own_signals_untouched();
            assert_eq!(helper.interrupt(), Interrupt::Sent);
            let (events, status) = until_exit(&mut helper);
            assert_eq!(events, []);
            assert_eq!(status, ExitKind::Signal(2));
            // The helper itself, once `fake-pkexec` and `env` replaced
            // themselves with it: all four at their default action (it
            // blocks three of them, which is not ignoring them).
            let mut helper = sandbox.start(Family::Update, "slow");
            hello(&mut helper);
            assert_eq!(
                ignored_signals(helper.pid()) & STARTED_IGNORED,
                0,
                "the helper got them ignored"
            );
            helper.authorized();
            helper.close_stdin();
            let (_, status) = until_exit(&mut helper);
            assert_eq!(status, ExitKind::Code(8));
        }

        #[cfg(debug_assertions)]
        #[test]
        fn interrupt_is_refused_once_authorized() {
            let sandbox = Sandbox::new();
            let mut helper = sandbox.start(Family::Update, "slow");
            hello(&mut helper);
            helper.authorized();
            assert_eq!(helper.interrupt(), Interrupt::TooLate);
            // Nothing sent: the helper (which blocks SIGINT to take it
            // itself) has no SIGINT pending.
            let status = std::fs::read_to_string(format!("/proc/{}/status", helper.pid())).unwrap();
            for key in ["SigPnd:", "ShdPnd:"] {
                let mask = status
                    .lines()
                    .find_map(|line| line.strip_prefix(key))
                    .unwrap()
                    .trim();
                let mask = u64::from_str_radix(mask, 16).unwrap();
                assert_eq!(
                    mask & (1 << (Signal::INT.as_raw() - 1)),
                    0,
                    "{key} {mask:x}"
                );
            }
            helper.close_stdin();
            let (_, status) = until_exit(&mut helper);
            assert_eq!(status, ExitKind::Code(8));
        }

        #[cfg(debug_assertions)]
        #[test]
        fn exit_is_reported_once_after_both_pipes_closed() {
            let sandbox = Sandbox::new();
            sandbox.fifo("linger.gate");
            let mut helper = sandbox.start(Family::Install, "linger");
            // Once the process has ended, its lingering child is let go.
            let pid = Pid::from_raw(helper.pid() as i32).unwrap();
            let pidfd = pidfd_open(pid, PidfdFlags::empty()).unwrap();
            let gate = sandbox.at("fake/linger.gate");
            let release = std::thread::spawn(move || {
                let mut fds = [PollFd::new(&pidfd, PollFlags::IN)];
                poll(&mut fds, None).unwrap();
                std::fs::write(gate, "go\n").unwrap();
            });
            let (events, status) = until_exit(&mut helper);
            release.join().unwrap();
            assert_eq!(
                events,
                [HelperEvent::Line(b"fake-pkexec: lingered".to_vec())]
            );
            assert_eq!(status, ExitKind::Code(0));
            assert!(matches!(helper.next(None), Err(ExecError::Refused(_))));
            assert_eq!(helper.end().unwrap(), ExitKind::Code(0));
        }
    }

    /// The keyring repair's root calls ([`ROOT_CALLS`]): what their argvs
    /// may hold, and how [`Exec::run_root`] starts and bounds them.
    mod root_calls {
        use super::*;
        use crate::test_support::Scratch;

        /// The `pacman-key` options the store never passes.
        const FORBIDDEN: [&str; 9] = [
            "--init",
            "--recv-keys",
            "--refresh-keys",
            "--lsign-key",
            "--edit-key",
            "--import",
            "--import-trustdb",
            "--keyserver",
            "--updatedb",
        ];

        fn id() -> TransactionId {
            "0123456789abcdef0123456789abcdef".parse().unwrap()
        }

        /// The longest run of hexadecimal digits in `text`.
        fn hex_run(text: &str) -> usize {
            text.split(|c: char| !c.is_ascii_hexdigit())
                .map(str::len)
                .max()
                .unwrap_or(0)
        }

        /// Every root argv, enumerated: one of four programs, the two
        /// populates the only `pacman-key` argvs, no forbidden option, and
        /// no run of 16 hexadecimal digits (a key id, a fingerprint) but the
        /// run's own id in the throwaway folder's path.
        #[test]
        fn every_root_argv_is_on_the_allow_list() {
            let home = GpgHome::of(&id(), GpgHomeLeaf::Helper);
            let mut programs = Vec::new();
            let mut pacman_key = Vec::new();
            for call in ROOT_CALLS {
                let argv = call.argv(call.needs_home().then_some(&home)).unwrap();
                check_root_argv(&call, &argv).unwrap();
                assert_eq!(argv[0], call.program.path());
                for arg in &argv {
                    assert!(
                        !FORBIDDEN.iter().any(|bad| arg.starts_with(bad)),
                        "{argv:?}"
                    );
                    if arg != home.as_str() {
                        assert!(hex_run(arg) < 16, "{argv:?}");
                    }
                }
                if call.needs_home() {
                    assert_eq!(call.program, Program::Gpg, "{argv:?}");
                    assert_eq!(
                        home.as_str(),
                        "/run/hyprnux-store/0123456789abcdef0123456789abcdef/gpg-helper"
                    );
                }
                programs.push(call.program);
                if call.program == Program::PacmanKey {
                    pacman_key.push(argv);
                }
            }
            programs.dedup();
            assert_eq!(
                programs,
                [
                    Program::Pacman,
                    Program::Gpg,
                    Program::PacmanKey,
                    Program::KeyringCheck
                ]
            );
            let allowed: Vec<Vec<String>> = PACMAN_KEY_ARGVS
                .iter()
                .map(|argv| argv.iter().map(ToString::to_string).collect())
                .collect();
            assert_eq!(pacman_key, allowed);
            assert_eq!(
                allowed,
                [vec![
                    "/usr/bin/pacman-key",
                    "--populate",
                    "archlinux",
                    "hyprnux"
                ]]
            );
            assert_eq!(
                (
                    Program::PacmanKey.path(),
                    Program::Gpg.path(),
                    Program::KeyringCheck.path()
                ),
                (
                    "/usr/bin/pacman-key",
                    "/usr/bin/gpg",
                    "/usr/share/libalpm/scripts/hyprnux-keyring-check"
                )
            );
            // The populate's bounds; every other run 30 s.
            for call in ROOT_CALLS {
                if call.program == Program::PacmanKey {
                    assert_eq!(call.limits, POPULATE_LIMITS);
                    assert_eq!(
                        (POPULATE_LIMITS.total, POPULATE_LIMITS.inactivity),
                        (Duration::from_secs(300), Some(Duration::from_secs(120)))
                    );
                } else {
                    assert_eq!(call.limits.total, Duration::from_secs(30));
                    assert_eq!(call.limits.inactivity, None);
                }
            }
        }

        /// A call off the list, an argv that is not the call's, and a
        /// throwaway folder where the call names none (or none where it
        /// names one) are refused before anything starts.
        #[test]
        fn anything_else_is_refused_before_it_starts() {
            let home = GpgHome::of(&id(), GpgHomeLeaf::Runner);
            let init = RootCall {
                program: Program::PacmanKey,
                args: &[RootArg::Fixed("--init")],
                limits: POPULATE_LIMITS,
            };
            let argv = init.argv(None).unwrap();
            assert!(matches!(
                check_root_argv(&init, &argv),
                Err(ExecError::Refused(_))
            ));
            let owned =
                |argv: &[&str]| -> Vec<String> { argv.iter().map(ToString::to_string).collect() };
            for (call, argv) in [
                (
                    POPULATE_ARCHLINUX_HYPRNUX,
                    owned(&["/usr/bin/pacman-key", "--populate", "archlinux", "--init"]),
                ),
                (
                    POPULATE_ARCHLINUX_HYPRNUX,
                    owned(&["/usr/bin/pacman-key", "--lsign-key", "3DA59F85B9821E2C"]),
                ),
                (
                    POPULATE_ARCHLINUX_HYPRNUX,
                    owned(&["/usr/bin/gpg", "--populate", "archlinux", "hyprnux"]),
                ),
                (
                    KEYRING_CHECK_HYPRNUX,
                    owned(&["/usr/bin/pacman-key", "--populate", "archlinux"]),
                ),
            ] {
                assert!(
                    matches!(check_root_argv(&call, &argv), Err(ExecError::Refused(_))),
                    "{argv:?}"
                );
            }
            assert!(matches!(
                POPULATE_ARCHLINUX_HYPRNUX.argv(Some(&home)),
                Err(ExecError::Refused(_))
            ));
            assert!(matches!(
                GPG_SHOW_HYPRNUX.argv(None),
                Err(ExecError::Refused(_))
            ));
            // Off the list, nothing starts, even with a stand-in there.
            let scratch = Scratch::new("root-call-off-list");
            place(
                &scratch,
                "usr/bin/pacman-key",
                "echo ran >\"${0%/usr/bin/pacman-key}/ran\"",
            );
            let exec = Exec::stand_in(scratch.path());
            assert!(matches!(
                exec.run_root(&init, None, None),
                Err(ExecError::Refused(_))
            ));
            assert!(!scratch.path().join("ran").exists());
            // The refusing and fixture runners start no root run.
            assert!(matches!(
                Exec::Refuse.run_root(&POPULATE_ARCHLINUX_HYPRNUX, None, None),
                Err(ExecError::Refused(_))
            ));
        }

        /// Arch's populate alone is no longer a root call: as its own call
        /// or as the argv of the one populate, it is refused, and its
        /// stand-in never starts.
        #[test]
        fn the_populate_of_archlinux_alone_is_refused() {
            let arch_alone = RootCall {
                program: Program::PacmanKey,
                args: &[RootArg::Fixed("--populate"), RootArg::Fixed("archlinux")],
                limits: POPULATE_LIMITS,
            };
            let argv: Vec<String> = ["/usr/bin/pacman-key", "--populate", "archlinux"]
                .iter()
                .map(ToString::to_string)
                .collect();
            assert_eq!(arch_alone.argv(None).unwrap(), argv);
            for call in [arch_alone, POPULATE_ARCHLINUX_HYPRNUX] {
                assert!(
                    matches!(check_root_argv(&call, &argv), Err(ExecError::Refused(_))),
                    "{call:?}"
                );
            }
            let scratch = Scratch::new("root-call-arch-alone");
            place(
                &scratch,
                "usr/bin/pacman-key",
                "echo ran >\"${0%/usr/bin/pacman-key}/ran\"",
            );
            assert!(matches!(
                Exec::stand_in(scratch.path()).run_root(&arch_alone, None, None),
                Err(ExecError::Refused(_))
            ));
            assert!(!scratch.path().join("ran").exists());
        }

        /// `script` as the stand-in at `path` below the scratch folder,
        /// written by `write_executable` so no test thread holds it open
        /// for writing when it starts (`ETXTBSY`).
        fn place(scratch: &Scratch, path: &str, script: &str) {
            let file = scratch.path().join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            crate::test_support::write_executable(
                &file,
                format!("#!/usr/bin/bash\n{script}\n").as_bytes(),
                0o755,
            );
        }

        /// The environment cleared but `LC_ALL=C` and `PATH=/usr/bin`,
        /// stdin `/dev/null`, a process group of its own.
        #[test]
        fn a_root_run_starts_bare() {
            let scratch = Scratch::new("root-call-bare");
            place(
                &scratch,
                "usr/share/libalpm/scripts/hyprnux-keyring-check",
                "/usr/bin/tr '\\0' '\\n' </proc/$$/environ | /usr/bin/sort\n\
                 /usr/bin/readlink /proc/$$/fd/0\n\
                 read -r -a stat </proc/$$/stat; [[ ${stat[4]} == $$ ]] && echo own-group\n\
                 printf '%s\\n' \"$@\"",
            );
            let ran = Exec::stand_in(scratch.path())
                .run_root(&KEYRING_CHECK_HYPRNUX, None, None)
                .unwrap();
            assert_eq!(ran.status, ExitKind::Code(0));
            assert_eq!(
                String::from_utf8(ran.stdout).unwrap(),
                "LC_ALL=C\nPATH=/usr/bin\n/dev/null\nown-group\n\
                 /etc/pacman.d/gnupg\n/usr/share/pacman/keyrings\nhyprnux\n"
            );
        }

        /// The populate's silence deadline, shortened by the runner's
        /// watchdog: past it the group is stopped and the run refused.
        #[test]
        fn a_silent_populate_is_stopped() {
            let scratch = Scratch::new("root-call-silent");
            place(
                &scratch,
                "usr/bin/pacman-key",
                "echo started\nexec /usr/bin/sleep 600",
            );
            let started = Instant::now();
            let ran = Exec::stand_in(scratch.path()).run_root(
                &POPULATE_ARCHLINUX_HYPRNUX,
                None,
                Some(Duration::from_millis(300)),
            );
            assert_eq!(ran, Err(ExecError::TimedOut(Program::PacmanKey)));
            assert!(started.elapsed() < Duration::from_secs(30));
        }

        /// Past a cap, on either stream, the run is killed and refused,
        /// never cut.
        #[test]
        fn output_past_a_cap_is_refused() {
            let home = GpgHome::of(&id(), GpgHomeLeaf::Helper);
            for (script, refused) in [
                (
                    "/usr/bin/head -c 2000000 /dev/zero",
                    ExecError::StdoutTooLarge(Program::Gpg),
                ),
                (
                    "/usr/bin/head -c 200000 /dev/zero >&2",
                    ExecError::StderrTooLarge(Program::Gpg),
                ),
            ] {
                let scratch = Scratch::new("root-call-cap");
                place(&scratch, "usr/bin/gpg", script);
                assert_eq!(
                    Exec::stand_in(scratch.path()).run_root(&GPG_SHOW_ARCHLINUX, Some(&home), None),
                    Err(refused)
                );
            }
        }

        /// A stand-in that is missing or a link refuses: the real program
        /// never runs in its place.
        #[test]
        fn a_stand_in_that_cannot_apply_refuses() {
            let scratch = Scratch::new("root-call-stand-in");
            let exec = Exec::stand_in(scratch.path());
            assert!(matches!(
                exec.run_root(&POPULATE_ARCHLINUX_HYPRNUX, None, None),
                Err(ExecError::Refused(why)) if why.contains("is missing")
            ));
            place(&scratch, "elsewhere", "exit 0");
            std::fs::create_dir_all(scratch.path().join("usr/bin")).unwrap();
            std::os::unix::fs::symlink(
                scratch.path().join("elsewhere"),
                scratch.path().join("usr/bin/pacman-key"),
            )
            .unwrap();
            assert!(matches!(
                exec.run_root(&POPULATE_ARCHLINUX_HYPRNUX, None, None),
                Err(ExecError::Refused(why)) if why.contains("is a link")
            ));
        }
    }
}
