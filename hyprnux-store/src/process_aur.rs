//! The AUR build's root programs (`docs/privileged-helper.md` section
//! 9.2, "What it can start"), for the `build` entry point only:
//!
//! - `nft`, only `-f -` with the fixed ruleset on stdin and `-j list table
//!   inet hyprnux_aurbuild` ([`Exec::nft_load`], [`Exec::nft_list`]), each
//!   from a thread joined to the namespace they are for;
//! - pasta, from [`PastaArgv`] only ([`Exec::start_pasta`]);
//! - `unshare --user --net -- /usr/bin/cat` as pasta's account, the maker
//!   of a build namespace and of the user namespace that owns it, a fixed
//!   argv ([`Exec::start_netns_maker`], [`NETNS_MAKER_ARGS`]);
//! - `systemd-run --scope … systemd-nspawn …`, from [`ContainerArgv`] only
//!   ([`Exec::start_container`]);
//! - `systemctl stop` and `systemctl is-active` on that container's scope,
//!   named from the same [`ContainerArgv`]'s build id and step only
//!   ([`Exec::stop_scope`], [`Exec::scope_state`]), and on a checker run's
//!   service, named from its [`CheckerUnit`] only ([`Exec::stop_checker`],
//!   [`Exec::checker_state`]), for `build` and `install_aur` alike;
//! - the sweep's two (`build` only, B2): the build scopes still loaded
//!   ([`Exec::build_scopes`], a fixed argv) and `systemctl stop` on one of
//!   them, named from a build id and a step only ([`Exec::stop_left_scope`]);
//! - pacman's base commit (B4), in a mount and a PID namespace of its own
//!   with a new `/proc` and a `/dev` of six nodes ([`Exec::start_base_commit`],
//!   [`BaseMounts`]).
//!
//! Each starts through this module's parent's one `spawn`, with its cleared
//! environment, its descriptor hardening and its reset signals. A fixture
//! runner and the refusing runner start none of them; the stand-in runner
//! starts each one's stand-in.
//!
//! **A container, pasta and the namespace maker end with the helper.** Each gets `SIGTERM` when
//! the thread that started it ends, and does not start at all once the
//! helper is gone (`ParentDeath`). The kernel ties that signal to the
//! starting thread, so both start from the helper's main thread only:
//! `aur::main` runs the build verb on it ([`Exec::start_container`] from
//! the container runner's `watch`, [`Exec::start_pasta`] from
//! `Networks::make` through `SystemPrims::start_pasta`); the helper's other
//! threads (its signal waiter, and the short ones that join a build
//! namespace for `nft` or bind a holder) start neither.
//! The real runner refuses to start either from any other thread, before
//! anything runs (`Exec::refuse_off_the_main_thread`): a future caller on a
//! worker thread would see its child die silently with that thread.
//!
//! `nft -f -` reads the ruleset from a memfd on stdin. The parent's bounded
//! runner hands a child stdin with a second input at descriptor 3; nft gets
//! an empty memfd there, which it never reads.

use std::ffi::CStr;
use std::os::fd::OwnedFd;

use rustix::fs::{memfd_create, MemfdFlags};

use super::{
    run_bounded, spawn, spawn_as, CallInput, Exec, ExecError, Limits, Mutation, Output, Program,
    RunAs, RunningMutation,
};
use crate::backend::pacman::argv::Stage;
use crate::helper::aur::build::container::{ContainerArgv, STOP_TIMEOUT_SECS};
use crate::helper::aur::build::paths;
use crate::helper::aur::build::step::{BuildId, Step};
use crate::helper::aur::checker::CheckerUnit;
use crate::helper::aur::net::pasta::PastaArgv;
use crate::helper::aur::net::table::{LISTING_MAX, TABLE_FAMILY, TABLE_NAME};
use rustix::process::{pidfd_send_signal, Signal};
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

/// Whether thread `tid` is the main thread of process `pid`: on Linux the
/// main thread's id is the process's.
fn on_main_thread(tid: rustix::process::Pid, pid: rustix::process::Pid) -> bool {
    tid == pid
}

/// `nft`'s load: the ruleset on stdin, nothing else.
pub const NFT_LOAD_ARGS: [&str; 2] = ["-f", "-"];

/// The namespace maker's argv: a user namespace and a network namespace
/// in one `unshare` call (the user namespace made first, so it owns the
/// network namespace), then `cat`, which echoes the maker's stdin and ends
/// when it closes. No `--fork`, no map, no mount: the helper maps the user
/// namespace from outside.
pub const NETNS_MAKER_ARGS: [&str; 4] = ["--user", "--net", "--", "/usr/bin/cat"];

/// `nft`'s read-back, in JSON.
pub const NFT_LIST_ARGS: [&str; 5] = ["-j", "list", "table", TABLE_FAMILY, TABLE_NAME];

/// One `nft` run: a few hundred rules at most, loaded or listed in well
/// under a second.
const NFT_LIMITS: Limits = Limits {
    timeout: Duration::from_secs(30),
    stdout_max: LISTING_MAX,
    stderr_max: 16 * 1024,
};

/// The sweep's listing of the build scopes still loaded: one line each,
/// the unit's name first.
pub const BUILD_SCOPES_ARGS: [&str; 7] = [
    "list-units",
    "--plain",
    "--no-legend",
    "--no-pager",
    "--type=scope",
    "--",
    "hyprnux-store-build-*",
];

/// The listing: a line per scope, its description `systemd-run`'s whole
/// command line, so a few KiB each.
const BUILD_SCOPES_LIMITS: Limits = Limits {
    timeout: Duration::from_secs(30),
    stdout_max: 512 * 1024,
    stderr_max: 16 * 1024,
};

/// One `systemctl` call on a scope. systemd stops a scope with `SIGTERM`
/// to what is left in it, then `SIGKILL` after the scope's
/// `TimeoutStopSec`: the stop waits for that, and 10 s more.
const SYSTEMCTL_LIMITS: Limits = Limits {
    timeout: Duration::from_secs(STOP_TIMEOUT_SECS + 10),
    stdout_max: 4 * 1024,
    stderr_max: 16 * 1024,
};

fn io_error(errno: rustix::io::Errno) -> ExecError {
    ExecError::Io(io::Error::from(errno).kind())
}

/// A base commit that could not start, with the system's error number.
fn start_error(errno: rustix::io::Errno) -> ExecError {
    ExecError::Spawn(errno.into())
}

/// `bytes` in a memfd, for a child's input.
fn memfd(name: &str, bytes: &[u8]) -> Result<std::os::fd::OwnedFd, ExecError> {
    let fd = memfd_create(name, MemfdFlags::CLOEXEC).map_err(io_error)?;
    let mut rest = bytes;
    while !rest.is_empty() {
        match rustix::io::write(&fd, rest) {
            Ok(0) => return Err(ExecError::Io(io::ErrorKind::WriteZero)),
            Ok(n) => rest = &rest[n..],
            Err(rustix::io::Errno::INTR) => {}
            Err(errno) => return Err(io_error(errno)),
        }
    }
    Ok(fd)
}

/// The base commit's `/dev` (`docs/privileged-helper.md` section 9.3):
/// each node's name, the host's node bound onto it read-write, and the
/// device that node must be. Nothing else.
pub const BASE_DEV_NODES: [(&CStr, &CStr, u32, u32); 6] = [
    (c"null", c"/dev/null", 1, 3),
    (c"zero", c"/dev/zero", 1, 5),
    (c"full", c"/dev/full", 1, 7),
    (c"random", c"/dev/random", 1, 8),
    (c"urandom", c"/dev/urandom", 1, 9),
    (c"tty", c"/dev/tty", 5, 0),
];

/// The base tree, its path, and its `proc` and `dev` folders, opened by
/// root by descriptor (no link followed) in the helper's own mount
/// namespace: what the base commit's pacman mounts onto
/// ([`MountPoints`]), once found again from its own namespace
/// ([`in_this_namespace`](Self::in_this_namespace)).
#[derive(Debug)]
pub struct BaseMounts {
    base: OwnedFd,
    here: PathBuf,
    proc_dir: OwnedFd,
    dev_dir: OwnedFd,
}

impl BaseMounts {
    /// `here` is the base's absolute path, `base` that folder opened.
    pub fn new(base: OwnedFd, here: PathBuf, proc_dir: OwnedFd, dev_dir: OwnedFd) -> Self {
        Self {
            base,
            here,
            proc_dir,
            dev_dir,
        }
    }

    /// The same three folders, opened again from the calling thread's
    /// mount namespace, which it made after root opened them: a folder
    /// opened in the helper's namespace stays a place of that namespace,
    /// and so does any lookup from it, and a mount onto it from another is
    /// refused (`EINVAL`).
    ///
    /// The base from this thread's `/`, then `proc` and `dev` from that
    /// base, each with `openat2` beneath its folder, no link of any kind
    /// followed (`RESOLVE_BENEATH | RESOLVE_NO_SYMLINKS |
    /// RESOLVE_NO_MAGICLINKS`). Each must be the folder root opened (its
    /// device and inode), or nothing starts. Root's own descriptors are
    /// closed here, before any fork.
    fn in_this_namespace(self) -> Result<MountPoints, ExecError> {
        use rustix::fs::{fstat, open, openat2, Mode, OFlags, ResolveFlags};
        let resolve =
            ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS;
        let folder = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let again = |dir: &OwnedFd, path: &Path, held: &OwnedFd, name: &str| {
            let found = openat2(dir, path, folder, Mode::empty(), resolve).map_err(start_error)?;
            let (found_stat, held_stat) = (
                fstat(&found).map_err(start_error)?,
                fstat(held).map_err(start_error)?,
            );
            if (found_stat.st_dev, found_stat.st_ino) != (held_stat.st_dev, held_stat.st_ino) {
                return Err(ExecError::Refused(format!(
                    "{name} in the base commit's namespace is not the folder root opened"
                )));
            }
            Ok(found)
        };
        let Ok(below_root) = self.here.strip_prefix("/") else {
            return Err(ExecError::Refused(
                "the base's path is not absolute".to_string(),
            ));
        };
        let root = open("/", folder | OFlags::PATH, Mode::empty()).map_err(start_error)?;
        let base = again(&root, below_root, &self.base, "<Base>")?;
        let proc_dir = again(&base, Path::new("proc"), &self.proc_dir, "<Base>/proc")?;
        let dev_dir = again(&base, Path::new("dev"), &self.dev_dir, "<Base>/dev")?;
        drop(self);
        Ok(MountPoints { proc_dir, dev_dir })
    }
}

/// The base tree's `proc` and `dev` folders, opened from the base commit's
/// own mount namespace ([`BaseMounts::in_this_namespace`]), which its
/// pacman mounts onto before its hardening, as PID 1 of its own PID
/// namespace ([`Exec::start_base_commit`]):
///
/// 1. a new procfs of that PID namespace (never the host's `/proc`):
///    `nosuid,nodev,noexec,hidepid=invisible`, onto `proc`;
/// 2. a tmpfs, `nosuid,noexec,mode=0755`, onto `dev`;
/// 3. in it, an empty file for each of [`BASE_DEV_NODES`], the host's node
///    bound onto it (after checking it is that device).
///
/// Each is reached by descriptor (`fsmount`, `open_tree`, `move_mount`),
/// never by a path in the base. The mounts end with the namespace, when
/// pacman does.
#[derive(Debug)]
pub(super) struct MountPoints {
    proc_dir: OwnedFd,
    dev_dir: OwnedFd,
}

impl MountPoints {
    /// The mounts, in the child before `exec`: system calls only, on the
    /// descriptors held and constant C strings (no allocation, no lock).
    pub(super) fn mount(&self) -> io::Result<()> {
        use rustix::fs::{fstat, makedev, openat, FileType, Mode, OFlags, CWD};
        use rustix::mount::{
            fsconfig_create, fsconfig_set_string, fsmount, fsopen, move_mount, open_tree,
            FsMountFlags, FsOpenFlags, MountAttrFlags, MoveMountFlags, OpenTreeFlags,
        };
        let onto =
            MoveMountFlags::MOVE_MOUNT_F_EMPTY_PATH | MoveMountFlags::MOVE_MOUNT_T_EMPTY_PATH;
        let proc = fsopen(c"proc", FsOpenFlags::FSOPEN_CLOEXEC)?;
        fsconfig_set_string(&proc, c"hidepid", c"invisible")?;
        fsconfig_create(&proc)?;
        let proc = fsmount(
            &proc,
            FsMountFlags::FSMOUNT_CLOEXEC,
            MountAttrFlags::MOUNT_ATTR_NOSUID
                | MountAttrFlags::MOUNT_ATTR_NODEV
                | MountAttrFlags::MOUNT_ATTR_NOEXEC,
        )?;
        move_mount(&proc, c"", &self.proc_dir, c"", onto)?;
        let dev = fsopen(c"tmpfs", FsOpenFlags::FSOPEN_CLOEXEC)?;
        fsconfig_set_string(&dev, c"mode", c"0755")?;
        fsconfig_create(&dev)?;
        let dev = fsmount(
            &dev,
            FsMountFlags::FSMOUNT_CLOEXEC,
            MountAttrFlags::MOUNT_ATTR_NOSUID | MountAttrFlags::MOUNT_ATTR_NOEXEC,
        )?;
        move_mount(&dev, c"", &self.dev_dir, c"", onto)?;
        for (name, host, major, minor) in BASE_DEV_NODES {
            let made = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW;
            drop(openat(&dev, name, made | OFlags::CLOEXEC, Mode::empty())?);
            let node = open_tree(
                CWD,
                host,
                OpenTreeFlags::OPEN_TREE_CLONE
                    | OpenTreeFlags::OPEN_TREE_CLOEXEC
                    | OpenTreeFlags::AT_SYMLINK_NOFOLLOW,
            )?;
            let stat = fstat(&node)?;
            if FileType::from_raw_mode(stat.st_mode) != FileType::CharacterDevice
                || stat.st_rdev != makedev(major, minor)
            {
                return Err(rustix::io::Errno::NODEV.into());
            }
            let target = openat(
                &dev,
                name,
                OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )?;
            move_mount(&node, c"", &target, c"", onto)?;
        }
        Ok(())
    }
}

impl Exec {
    /// Starts the AUR build's base commit (section 9.3): `mutation`, which
    /// must be that stage's, from a thread of its own ([`base_commit_thread`])
    /// that first leaves for a new mount namespace and a new PID namespace
    /// (`unshare(CLONE_NEWNS | CLONE_NEWPID)`, as `unshare --mount --pid
    /// --fork --propagation private` does) and makes every mount there
    /// private; pacman is the first process of that PID namespace and
    /// mounts `mounts` before its hardening. The namespaces end with
    /// pacman. The caller reads it as any root run.
    ///
    /// The thread lives until pacman ended, and pacman is killed
    /// (`SIGKILL`, `PR_SET_PDEATHSIG`) when it ends: a helper that dies
    /// takes its base commit, and so the whole namespace, with it; no root
    /// pacman is left in the base. The stand-in runner starts the stand-in
    /// pacman the same way, with no namespace and no mount (its tests are
    /// not root; the namespace tests run the thread itself in a user
    /// namespace, section 9.10); a fixture runner and the refusing one
    /// refuse.
    pub fn start_base_commit(
        &self,
        mutation: &Mutation,
        mounts: BaseMounts,
    ) -> Result<RunningMutation, ExecError> {
        if mutation.stage != Stage::BaseCommit {
            return Err(ExecError::Refused(format!(
                "{:?} does not run in the base commit's namespaces",
                mutation.stage
            )));
        }
        match self {
            Self::Real(_) => base_commit_thread(
                Path::new(Program::Pacman.path()).to_owned(),
                mutation.clone(),
                Some(mounts),
            ),
            #[cfg(any(test, debug_assertions))]
            Self::StandIn(stand_in) => {
                drop(mounts);
                #[cfg(test)]
                if let Some(errno) = stand_in.base_commit_fails {
                    return Err(ExecError::Spawn(super::SpawnError::os(errno)));
                }
                base_commit_thread(stand_in.checked(Program::Pacman)?, mutation.clone(), None)
            }
            #[cfg(any(test, debug_assertions))]
            Self::Fixture(_) => Err(ExecError::Refused(
                "a fixture runner starts no root run".to_string(),
            )),
            Self::Refuse => Err(ExecError::Refused(
                "this runner starts nothing (a root run)".to_string(),
            )),
        }
    }

    /// The path `program` starts from here: the program, or its stand-in.
    fn aur_program(&self, program: Program) -> Result<std::path::PathBuf, ExecError> {
        match self {
            Self::Real(_) => Ok(Path::new(program.path()).to_owned()),
            #[cfg(any(test, debug_assertions))]
            Self::Fixture(_) => Err(ExecError::Refused(format!(
                "a fixture runner starts no {}",
                program.path()
            ))),
            #[cfg(any(test, debug_assertions))]
            Self::StandIn(stand_in) => stand_in.checked(program),
            Self::Refuse => Err(ExecError::Refused(format!(
                "this runner starts nothing ({})",
                program.path()
            ))),
        }
    }

    /// Refuses, before anything starts, a container or pasta started from a
    /// thread that is not the process's main one: `PR_SET_PDEATHSIG` follows
    /// the thread that forked, so a child started from a worker would be
    /// sent `SIGTERM` when that thread ends, long before the helper does.
    /// Only the real runner is held to it (and a stand-in made for the test
    /// of the rule): the other stand-ins and the fixture runner are the
    /// tests', which run on threads of their own, and start no real
    /// program.
    fn refuse_off_the_main_thread(&self) -> Result<(), ExecError> {
        let held = match self {
            Self::Real(_) => true,
            #[cfg(any(test, debug_assertions))]
            Self::StandIn(stand_in) => stand_in.main_thread_only,
            _ => false,
        };
        if held && !on_main_thread(rustix::thread::gettid(), rustix::process::getpid()) {
            return Err(ExecError::Refused(
                "a container or pasta starts from the main thread only (its death signal \
                 follows the thread that starts it)"
                    .into(),
            ));
        }
        Ok(())
    }

    /// `nft -f -` with `ruleset` on stdin, from the calling thread's
    /// network namespace.
    pub fn nft_load(&self, ruleset: &str) -> Result<Output, ExecError> {
        let path = self.aur_program(Program::Nft)?;
        let input = CallInput {
            stdin: memfd("nft-ruleset", ruleset.as_bytes())?,
            fd3: memfd("nft-unused", &[])?,
        };
        run_bounded(
            &path,
            Program::Nft,
            NFT_LOAD_ARGS,
            NFT_LIMITS,
            Some(input),
            false,
            |_| {},
        )
    }

    /// `nft -j list table inet hyprnux_aurbuild`, from the calling thread's
    /// network namespace: at most [`LISTING_MAX`] bytes of JSON.
    pub fn nft_list(&self) -> Result<Output, ExecError> {
        let path = self.aur_program(Program::Nft)?;
        run_bounded(
            &path,
            Program::Nft,
            NFT_LIST_ARGS,
            NFT_LIMITS,
            None,
            false,
            |_| {},
        )
    }

    /// Starts pasta, its stdin closed and its output read like a root
    /// run's, in a process group of its own, ending with the calling
    /// thread: the helper's main thread (see the module's doc).
    pub fn start_pasta(&self, argv: &PastaArgv) -> Result<RunningMutation, ExecError> {
        self.refuse_off_the_main_thread()?;
        let path = self.aur_program(Program::Pasta)?;
        let spawned = spawn(
            &path,
            Program::Pasta,
            argv.args(),
            Stdio::null(),
            None,
            true,
            true,
        )?;
        RunningMutation::started(spawned, true)
    }

    /// Starts the namespace maker ([`NETNS_MAKER_ARGS`]) as `account`
    /// (pasta's, `hyprnux-aurnet`), its stdin a pipe the caller holds
    /// ([`RunningMutation::take_stdin`]), in a process group of its own,
    /// ending with the calling thread: the helper's main thread.
    ///
    /// `unshare` makes the user namespace and the network namespace in one
    /// call, as `account`, so `account` owns the user namespace and the
    /// user namespace the network namespace; then `cat` echoes what it is
    /// sent until its stdin closes. The caller maps the user namespace,
    /// binds both, and closes the pipe (`SystemPrims::make_holder`).
    pub fn start_netns_maker(&self, account: RunAs) -> Result<RunningMutation, ExecError> {
        self.refuse_off_the_main_thread()?;
        let path = self.aur_program(Program::Unshare)?;
        let spawned = spawn_as(
            &path,
            Program::Unshare,
            NETNS_MAKER_ARGS,
            Stdio::piped(),
            true,
            true,
            account,
        )?;
        RunningMutation::started(spawned, true)
    }

    /// Starts one step's container: `systemd-run --scope`, which execs
    /// nspawn in the scope it made. Its stdin is closed, its console is
    /// its output, and it runs in a process group of its own, ending with
    /// the calling thread: the helper's main thread (see the module's doc).
    pub fn start_container(&self, argv: &ContainerArgv) -> Result<RunningMutation, ExecError> {
        self.refuse_off_the_main_thread()?;
        let path = self.aur_program(Program::SystemdRun)?;
        let spawned = spawn(
            &path,
            Program::SystemdRun,
            argv.args(),
            Stdio::null(),
            None,
            true,
            true,
        )?;
        RunningMutation::started(spawned, true)
    }

    /// `systemctl --no-ask-password stop -- <scope>`: what is left of a
    /// step's scope once its nspawn is gone. A scope that is not loaded
    /// (exit 5) is already gone.
    pub fn stop_scope(&self, argv: &ContainerArgv) -> Result<Output, ExecError> {
        self.stop_unit(&paths::scope(argv.id(), argv.step()))
    }

    /// `systemctl is-active -- <scope>`: its state on stdout (`inactive`
    /// for a scope that is gone).
    pub fn scope_state(&self, argv: &ContainerArgv) -> Result<Output, ExecError> {
        self.unit_state(&paths::scope(argv.id(), argv.step()))
    }

    /// `systemctl list-units … -- hyprnux-store-build-*`
    /// ([`BUILD_SCOPES_ARGS`]): the build scopes still loaded, for the
    /// sweep.
    pub fn build_scopes(&self) -> Result<Output, ExecError> {
        let path = self.aur_program(Program::Systemctl)?;
        run_bounded(
            &path,
            Program::Systemctl,
            BUILD_SCOPES_ARGS,
            BUILD_SCOPES_LIMITS,
            None,
            false,
            |_| {},
        )
    }

    /// [`stop_scope`](Self::stop_scope) on the scope of `step` of the build
    /// `id`, which a killed helper left: the sweep's.
    pub fn stop_left_scope(&self, id: &BuildId, step: Step) -> Result<Output, ExecError> {
        self.stop_unit(&paths::scope(id, step))
    }

    /// [`stop_scope`](Self::stop_scope) on a checker run's service, once
    /// its `systemd-run --pipe` ended, whatever its end.
    pub fn stop_checker(&self, unit: &CheckerUnit) -> Result<Output, ExecError> {
        self.stop_unit(&unit.service())
    }

    /// [`scope_state`](Self::scope_state) of a checker run's service.
    pub fn checker_state(&self, unit: &CheckerUnit) -> Result<Output, ExecError> {
        self.unit_state(&unit.service())
    }

    /// `systemctl --no-ask-password stop -- <unit>`, `unit` named by its
    /// typed source only.
    fn stop_unit(&self, unit: &str) -> Result<Output, ExecError> {
        let path = self.aur_program(Program::Systemctl)?;
        let args = ["--no-ask-password", "stop", "--", unit];
        run_bounded(
            &path,
            Program::Systemctl,
            args,
            SYSTEMCTL_LIMITS,
            None,
            false,
            |_| {},
        )
    }

    /// `systemctl is-active -- <unit>`, `unit` named by its typed source
    /// only.
    fn unit_state(&self, unit: &str) -> Result<Output, ExecError> {
        let path = self.aur_program(Program::Systemctl)?;
        let args = ["is-active", "--", unit];
        run_bounded(
            &path,
            Program::Systemctl,
            args,
            SYSTEMCTL_LIMITS,
            None,
            false,
            |_| {},
        )
    }
}

impl RunningMutation {
    /// Sends `SIGTERM` through the pidfd, unless the child already exited:
    /// how the build stops a container or pasta.
    pub fn terminate(&mut self) -> io::Result<()> {
        self.signal(Signal::TERM)
    }

    /// Sends `SIGKILL` through the pidfd, unless the child already exited:
    /// a pasta still there 10 s after [`terminate`](Self::terminate).
    pub fn kill(&mut self) -> io::Result<()> {
        self.signal(Signal::KILL)
    }

    /// Whether the child exited, without waiting: one `poll` of its pidfd
    /// with no timeout. pasta's liveness, once its link is up and before
    /// each `Fetch`.
    pub fn has_exited(&mut self) -> io::Result<bool> {
        if self.exited || self.running.reaped {
            return Ok(true);
        }
        let now = rustix::event::Timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        let mut fds = [rustix::event::PollFd::new(
            &self.running.pidfd,
            rustix::event::PollFlags::IN,
        )];
        loop {
            match rustix::event::poll(&mut fds, Some(&now)) {
                Ok(_) => break,
                Err(rustix::io::Errno::INTR) => {}
                Err(errno) => return Err(io::Error::from(errno)),
            }
        }
        if !fds[0].revents().is_empty() {
            self.exited = true;
        }
        Ok(self.exited)
    }

    fn signal(&mut self, signal: Signal) -> io::Result<()> {
        if self.exited || self.running.reaped {
            return Ok(());
        }
        pidfd_send_signal(&self.running.pidfd, signal).map_err(io::Error::from)
    }
}

/// [`Exec::start_base_commit`]'s thread: with `mounts` (the real
/// pacman's), it unshares the mount and PID namespaces, makes every mount
/// private and opens the mount points again from there first
/// ([`BaseMounts::in_this_namespace`]); it starts `mutation` from `path`
/// killed with it ([`BaseRun`]), hands it to the caller, then waits on a
/// copy of its pidfd until it ended, and only then ends.
///
/// The order is what makes it safe: `PR_SET_PDEATHSIG` follows the thread
/// that forked, so a thread that ended before pacman would kill it at once,
/// and one that never asked for it would leave pacman running after the
/// helper died. When the copy cannot be made, pacman is killed (its drop)
/// and nothing is handed on. A wait that fails ends the thread, and so
/// pacman: a base commit cut short, which the caller sees and refuses.
fn base_commit_thread(
    path: std::path::PathBuf,
    mutation: Mutation,
    mounts: Option<BaseMounts>,
) -> Result<RunningMutation, ExecError> {
    let (hand, handed) = std::sync::mpsc::sync_channel(1);
    let thread = std::thread::Builder::new()
        .name("base-commit".to_string())
        .spawn(move || {
            let started = in_base_namespaces(mounts.is_some())
                .and_then(|()| mounts.map(BaseMounts::in_this_namespace).transpose())
                .and_then(|mounts| {
                    RunningMutation::start(&path, &mutation, Some(super::BaseRun { mounts }))
                });
            let watched = started.and_then(|running| {
                let pidfd = running
                    .pidfd_copy()
                    .map_err(|why| ExecError::Io(why.kind()))?;
                Ok((running, pidfd))
            });
            let pidfd = match watched {
                Ok((running, pidfd)) => {
                    if hand.send(Ok(running)).is_err() {
                        // No caller: the drop killed and reaped it.
                        return;
                    }
                    pidfd
                }
                Err(why) => {
                    let _ = hand.send(Err(why));
                    return;
                }
            };
            wait_for_end(&pidfd);
        });
    if let Err(why) = thread {
        return Err(ExecError::Spawn(why.into()));
    }
    handed.recv().unwrap_or_else(|_| {
        Err(ExecError::Refused(
            "the base commit's thread ended before it started pacman".to_string(),
        ))
    })
}

/// The base commit thread's namespaces, when `real`: a new mount namespace
/// and the PID namespace of its children, every mount made private.
fn in_base_namespaces(real: bool) -> Result<(), ExecError> {
    if !real {
        return Ok(());
    }
    // SAFETY: `unshare_unsafe`'s condition is that no other code relies on
    // what is unshared staying shared. A new mount namespace (and so this
    // thread's own file system attributes) and the PID namespace of its
    // children, on this thread alone, which starts pacman and waits for
    // it: no descriptor table or memory is unshared.
    unsafe {
        rustix::thread::unshare_unsafe(
            rustix::thread::UnshareFlags::NEWNS | rustix::thread::UnshareFlags::NEWPID,
        )
    }
    .map_err(start_error)?;
    rustix::mount::mount_change(
        "/",
        rustix::mount::MountPropagationFlags::REC | rustix::mount::MountPropagationFlags::PRIVATE,
    )
    .map_err(start_error)
}

/// Waits until the process of `pidfd` ended (its pidfd readable), without
/// reaping it: the caller does. Any error but `EINTR` ends the wait.
fn wait_for_end(pidfd: &OwnedFd) {
    use rustix::event::{poll, PollFd, PollFlags};
    loop {
        let mut fds = [PollFd::new(pidfd, PollFlags::IN)];
        match poll(&mut fds, None) {
            Ok(0) | Err(rustix::io::Errno::INTR) => {}
            Ok(_) | Err(_) => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::helper::aur::build::step::BuildId;
    use crate::helper::aur::net::pasta::{self, Linked};
    use crate::ident::TransactionId;
    use crate::process::MutationEvent;

    /// A stand-in under `base` for `program` that logs its argv and stdin.
    fn logging_stand_in(base: &Path, program: Program, exit: i32) {
        let path = base.join(program.path().trim_start_matches('/'));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let log = base.join("log");
        crate::test_support::write_executable(&path, format!(
                "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\ncat >> '{}'\nprintf 'out'\nexit {exit}\n",
                log.display(),
                log.display()
            ).as_bytes(), 0o755);
    }

    #[test]
    fn nft_gets_its_two_argvs_and_the_ruleset_on_stdin() {
        let base = crate::test_support::Scratch::new("process-aur");
        logging_stand_in(base.path(), Program::Nft, 0);
        let exec = Exec::stand_in(base.path());
        let loaded = exec.nft_load("table inet x {}\n").unwrap();
        assert!(loaded.status.is_success());
        let listed = exec.nft_list().unwrap();
        assert_eq!(listed.stdout, b"out");
        assert_eq!(
            std::fs::read_to_string(base.path().join("log")).unwrap(),
            "-f -\ntable inet x {}\n-j list table inet hyprnux_aurbuild\n"
        );
    }

    #[test]
    fn a_fixture_or_refusing_runner_starts_none_of_them() {
        let id = BuildId::new(
            "0123456789abcdef0123456789abcdef"
                .parse::<TransactionId>()
                .unwrap(),
        )
        .unwrap();
        let pasta = pasta::argv(&id, Linked::Fetch);
        let limits = crate::helper::aur::build::limits::Limits::compute(16 << 30, 8).unwrap();
        let container = crate::helper::aur::build::container::signed(
            &id,
            crate::helper::aur::build::container::SignedStep::Init,
            limits,
        );
        for exec in [Exec::Refuse, crate::process::FixtureExec::new().into_exec()] {
            assert!(matches!(exec.nft_load(""), Err(ExecError::Refused(_))));
            assert!(matches!(exec.nft_list(), Err(ExecError::Refused(_))));
            assert!(matches!(
                exec.start_pasta(&pasta),
                Err(ExecError::Refused(_))
            ));
            assert!(matches!(
                exec.start_container(&container),
                Err(ExecError::Refused(_))
            ));
        }
        // A stand-in that is missing refuses: the real program is never run.
        let base = crate::test_support::Scratch::new("process-aur");
        let exec = Exec::stand_in(base.path());
        assert!(matches!(exec.nft_list(), Err(ExecError::Refused(_))));
        assert!(matches!(
            exec.start_pasta(&pasta),
            Err(ExecError::Refused(_))
        ));
        assert!(matches!(
            exec.start_container(&container),
            Err(ExecError::Refused(_))
        ));
    }

    /// A base mutation of `stage` for the build `ID`.
    fn base_mutation(stage: Stage) -> Mutation {
        use crate::backend::pacman::argv::BaseSync;
        let own = "0123456789abcdef0123456789abcdef"
            .parse::<TransactionId>()
            .unwrap();
        let argv = match stage {
            Stage::BaseCommit => BaseSync::commit_step(&own),
            Stage::BaseDownload => BaseSync::download_step(&own),
            _ => BaseSync::plan_step(&own),
        };
        Mutation::new(stage, argv, &own, crate::process::MutationStdin::Null).unwrap()
    }

    /// A folder's descriptors, for [`BaseMounts`] nobody mounts.
    fn mounts(base: &Path) -> BaseMounts {
        let open = || {
            rustix::fs::open(
                base,
                rustix::fs::OFlags::RDONLY | rustix::fs::OFlags::DIRECTORY,
                rustix::fs::Mode::empty(),
            )
            .unwrap()
        };
        BaseMounts::new(open(), base.to_owned(), open(), open())
    }

    #[test]
    fn the_base_commit_starts_only_in_its_namespaces_and_nothing_else_does() {
        let base = crate::test_support::Scratch::new("process-aur");
        let exec = Exec::stand_in(base.path());
        // The plain start refuses the base commit; the namespaced one
        // refuses any other stage, before anything starts.
        let commit = base_mutation(Stage::BaseCommit);
        assert!(matches!(exec.start(&commit), Err(ExecError::Refused(_))));
        for stage in [Stage::BasePlan, Stage::BaseDownload] {
            assert!(matches!(
                exec.start_base_commit(&base_mutation(stage), mounts(base.path())),
                Err(ExecError::Refused(_))
            ));
        }
        // A fixture or refusing runner starts it nowhere.
        for exec in [Exec::Refuse, crate::process::FixtureExec::new().into_exec()] {
            assert!(matches!(
                exec.start_base_commit(&commit, mounts(base.path())),
                Err(ExecError::Refused(_))
            ));
        }
    }

    #[test]
    fn the_base_dev_is_the_six_nodes_the_host_has() {
        let names: Vec<_> = BASE_DEV_NODES
            .iter()
            .map(|(name, ..)| name.to_str().unwrap())
            .collect();
        assert_eq!(names, ["null", "zero", "full", "random", "urandom", "tty"]);
        for (name, host, major, minor) in BASE_DEV_NODES {
            assert_eq!(
                host.to_str().unwrap(),
                format!("/dev/{}", name.to_str().unwrap())
            );
            // The numbers the mount checks are the host's own.
            let stat = rustix::fs::lstat(host).unwrap();
            assert_eq!(
                rustix::fs::FileType::from_raw_mode(stat.st_mode),
                rustix::fs::FileType::CharacterDevice,
                "{host:?}"
            );
            let rdev = stat.st_rdev;
            assert_eq!(
                (rustix::fs::major(rdev), rustix::fs::minor(rdev)),
                (major, minor),
                "{host:?}"
            );
        }
    }

    #[test]
    fn pasta_runs_with_its_argv_until_terminated() {
        let base = crate::test_support::Scratch::new("process-aur");
        let path = base.path().join("usr/bin/pasta");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let log = base.path().join("log");
        crate::test_support::write_executable(&path, format!(
                "#!/bin/sh\nprintf '%s\\n' \"$*\" > '{}'\ntrap 'exit 0' TERM\nprintf 'up\\n'\nwhile :; do sleep 0.05; done\n",
                log.display()
            ).as_bytes(), 0o755);
        let id = BuildId::new(
            "0123456789abcdef0123456789abcdef"
                .parse::<TransactionId>()
                .unwrap(),
        )
        .unwrap();
        let exec = Exec::stand_in(base.path());
        let mut running = exec.start_pasta(&pasta::argv(&id, Linked::Fetch)).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        // Its first output: it started.
        loop {
            match running.next(&[], Some(deadline)).unwrap() {
                MutationEvent::Output { .. } => break,
                MutationEvent::Deadline => panic!("pasta's stand-in said nothing"),
                _ => {}
            }
        }
        running.terminate().unwrap();
        loop {
            match running.next(&[], Some(deadline)).unwrap() {
                MutationEvent::Finished { .. } => break,
                MutationEvent::Deadline => panic!("pasta's stand-in did not stop"),
                _ => {}
            }
        }
        // Signals after its end do nothing.
        running.terminate().unwrap();
        running.kill().unwrap();
        assert_eq!(
            std::fs::read_to_string(log).unwrap().trim_end(),
            pasta::argv(&id, Linked::Fetch).args().join(" ")
        );
    }

    // A container, pasta and the base commit end with a helper killed
    // outright. The helper is a fresh process of this test binary
    // (`death_intermediate`): it starts the three stand-ins as the build
    // does, says their pids once each said `up`, and waits. The test kills
    // it with `SIGKILL` and waits for each stand-in's end; the container
    // and pasta say they got `SIGTERM` in a file, and the base commit's
    // pacman, which gets `SIGKILL`, says nothing.

    /// Tells `death_intermediate` where its stand-ins are.
    const DEATH_BASE_VAR: &str = "HYPRNUX_STORE_TEST_DEATH_BASE";

    /// What `death_intermediate` prints before the two pids.
    const DEATH_PIDS: &str = "death-pids";

    /// A stand-in that says `up`, then waits; on `SIGTERM` it writes
    /// `<itself>.term` and exits 0.
    fn term_stand_in(base: &Path, program: Program) {
        let path = base.join(program.path().trim_start_matches('/'));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        crate::test_support::write_executable(
            &path,
            "#!/bin/sh\ntrap 'printf term > \"$0.term\"; exit 0' TERM\necho up\n\
             while :; do sleep 0.05; done\n"
                .as_bytes(),
            0o755,
        );
    }

    fn death_id() -> BuildId {
        BuildId::new(
            "0123456789abcdef0123456789abcdef"
                .parse::<TransactionId>()
                .unwrap(),
        )
        .unwrap()
    }

    /// The killed helper: run only by `a_container_and_pasta_end_with_a_killed_helper`,
    /// in a process of its own, never killed by anything else than it.
    #[test]
    #[ignore = "run by a_container_and_pasta_end_with_a_killed_helper only"]
    fn death_intermediate() {
        let Some(base) = std::env::var_os(DEATH_BASE_VAR) else {
            return;
        };
        let exec = Exec::stand_in(Path::new(&base));
        let id = death_id();
        let limits = crate::helper::aur::build::limits::Limits::compute(16 << 30, 8).unwrap();
        let container = crate::helper::aur::build::container::signed(
            &id,
            crate::helper::aur::build::container::SignedStep::Init,
            limits,
        );
        let mut started = [
            exec.start_pasta(&pasta::argv(&id, Linked::Fetch)).unwrap(),
            exec.start_container(&container).unwrap(),
            exec.start_base_commit(&base_mutation(Stage::BaseCommit), mounts(Path::new(&base)))
                .unwrap(),
        ];
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        for running in &mut started {
            loop {
                match running.next(&[], Some(deadline)).unwrap() {
                    MutationEvent::Output { .. } => break,
                    MutationEvent::Deadline => panic!("a stand-in said nothing"),
                    MutationEvent::Finished { status, .. } => {
                        panic!("a stand-in ended: {status:?}")
                    }
                    MutationEvent::Ready(_) => {}
                }
            }
        }
        println!(
            "{DEATH_PIDS} {} {} {}",
            started[0].pid(),
            started[1].pid(),
            started[2].pid()
        );
        // Until the test's `SIGKILL`.
        loop {
            std::thread::park();
        }
    }

    #[test]
    fn a_container_and_pasta_end_with_a_killed_helper() {
        use crate::test_support::child;
        use std::os::fd::AsFd;
        let base = crate::test_support::Scratch::new("process-aur-death");
        term_stand_in(base.path(), Program::Pasta);
        term_stand_in(base.path(), Program::SystemdRun);
        term_stand_in(base.path(), Program::Pacman);
        let module = module_path!().split_once("::").unwrap().1;
        let mut helper = super::super::ChildCommand::new(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                &format!("{module}::death_intermediate"),
                "--nocapture",
                "--test-threads=1",
            ])
            .env(DEATH_BASE_VAR, base.path())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // Taken while the helper is not reaped: every signal the test sends
        // it goes through this, never through a pid.
        let helper_fd = child::pidfd(&helper);
        let stdout = helper.stdout.take().unwrap();
        let stderr = helper.stderr.take().unwrap();
        // The line holding the pids, wherever it starts: under
        // `--test-threads=1` libtest writes `test <name> ... ` before the
        // test runs, with no newline, so the test's own words follow it on
        // that line.
        let pids_in = |said: &[u8]| -> Option<Vec<i32>> {
            let text = std::str::from_utf8(said).ok()?;
            let (_, rest) = text.split_once(DEATH_PIDS)?;
            let (line, _) = rest.split_once('\n')?;
            Some(
                line.split_whitespace()
                    .map(|pid| pid.parse().unwrap())
                    .collect(),
            )
        };
        // The helper's own deadline for its stand-ins is 10 s: past this
        // one, it is stuck, not slow.
        let bound = Duration::from_secs(20);
        let (said, read) = child::read_until(
            &[stdout.as_fd(), stderr.as_fd()],
            std::time::Instant::now() + bound,
            |said| pids_in(&said[0]).is_some(),
        );
        let pids = match (read, pids_in(&said[0])) {
            (child::Read::Enough, Some(pids)) => pids,
            (read, _) => {
                child::kill(&mut helper, helper_fd.as_fd());
                let why = match read {
                    child::Read::Deadline => format!("did not say within {bound:?}"),
                    _ => "ended before it said".to_string(),
                };
                panic!(
                    "the helper {why} its children's pids; it said: {}",
                    child::said_text(&said)
                );
            }
        };
        assert_eq!(pids.len(), 3, "three pids: {pids:?}");
        // Taken while the helper still holds them unreaped: these pids are
        // its three children.
        let children: Vec<_> = pids
            .iter()
            .map(|&pid| {
                rustix::process::pidfd_open(
                    rustix::process::Pid::from_raw(pid).unwrap(),
                    rustix::process::PidfdFlags::empty(),
                )
                .unwrap()
            })
            .collect();
        pidfd_send_signal(&helper_fd, Signal::KILL).unwrap();
        assert!(
            child::ended_by(
                helper_fd.as_fd(),
                std::time::Instant::now() + Duration::from_secs(10)
            ),
            "the helper outlived its SIGKILL"
        );
        helper.wait().unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let mut survivors = Vec::new();
        for (child, program) in
            children
                .iter()
                .zip([Program::Pasta, Program::SystemdRun, Program::Pacman])
        {
            let mut ended = false;
            while !ended {
                let now = std::time::Instant::now();
                if now >= deadline {
                    break;
                }
                let wait = super::super::time_left(deadline, now);
                let mut fds = [rustix::event::PollFd::new(
                    child,
                    rustix::event::PollFlags::IN,
                )];
                ended = rustix::event::poll(&mut fds, Some(&wait)).unwrap_or(0) > 0;
            }
            if !ended {
                // By its pidfd: never another process.
                let _ = pidfd_send_signal(child.as_fd(), Signal::KILL);
                survivors.push(program);
            }
        }
        assert!(survivors.is_empty(), "outlived the helper: {survivors:?}");
        for program in [Program::Pasta, Program::SystemdRun] {
            let term = base
                .path()
                .join(format!("{}.term", program.path().trim_start_matches('/')));
            assert_eq!(
                std::fs::read_to_string(&term).ok().as_deref(),
                Some("term"),
                "{program:?} did not get SIGTERM"
            );
        }
        // The base commit's pacman got SIGKILL: as PID 1 of its namespace,
        // it would ignore a SIGTERM.
        let term = base.path().join("usr/bin/pacman.term");
        assert!(!term.exists(), "the base commit got SIGTERM, not SIGKILL");
    }

    // The base commit in its namespaces, for real and without root. The
    // test runs a fresh process of this test binary (`ns_intermediate`)
    // under `unshare --user --map-root-user`: root of a user namespace of
    // its own, a libtest process (so several threads), it runs the real
    // `base_commit_thread` with real `BaseMounts` on a scratch base, and so
    // the real `unshare` from a thread that is not the main one, the real
    // reopening of the mount points, the real death check and the real
    // mounts; only pacman is a stand-in. Without unprivileged user
    // namespaces the test fails, and says why: it never skips.

    /// Tells `ns_intermediate` where its scratch is: `base/` (with `proc/`
    /// and `dev/`), `pacman` (the stand-in) and `report` (what it saw).
    const NS_SCRATCH_VAR: &str = "HYPRNUX_STORE_TEST_NS_SCRATCH";

    /// What `ns_intermediate` prints before its word on the start.
    const NS_SAID: &str = "ns-said";

    /// The scratch for one `ns_intermediate` run: its base, and a stand-in
    /// pacman that runs `body` with `$base` and `$report` set.
    fn ns_scratch(label: &str, body: &str) -> crate::test_support::Scratch {
        let scratch = crate::test_support::Scratch::new(label);
        let base = scratch.path().join("base");
        for dir in ["proc", "dev"] {
            std::fs::create_dir_all(base.join(dir)).unwrap();
        }
        crate::test_support::write_executable(
            &scratch.path().join("pacman"),
            format!(
                "#!/bin/sh\nbase='{}'\nreport='{}'\n{body}\n",
                base.display(),
                scratch.path().join("report").display()
            )
            .as_bytes(),
            0o755,
        );
        scratch
    }

    /// The base commit started for real in its namespaces: run only by
    /// the tests below, in a process of its own under `unshare --user`. It
    /// prints `ns-said up <pid>` once the stand-in said `up` (its pid in
    /// this process's PID namespace), then `ns-said ended <status>` and
    /// waits for the test's `SIGKILL`; or `ns-said refused <why>`.
    #[test]
    #[ignore = "run by the base commit's namespace tests only"]
    fn ns_intermediate() {
        use rustix::fs::{open, Mode, OFlags};
        let Some(scratch) = std::env::var_os(NS_SCRATCH_VAR) else {
            return;
        };
        let scratch = Path::new(&scratch);
        let here = scratch.join("base");
        let dir = |path: &Path| {
            open(
                path,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .unwrap()
        };
        let mounts = BaseMounts::new(
            dir(&here),
            here.clone(),
            dir(&here.join("proc")),
            dir(&here.join("dev")),
        );
        let started = base_commit_thread(
            scratch.join("pacman"),
            base_mutation(Stage::BaseCommit),
            Some(mounts),
        );
        let mut running = match started {
            Ok(running) => running,
            Err(why) => {
                println!("{NS_SAID} refused {why}");
                return;
            }
        };
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        let mut status = None;
        loop {
            match running.next(&[], Some(deadline)).unwrap() {
                MutationEvent::Output { bytes, .. } if bytes.starts_with(b"up") => {
                    println!("{NS_SAID} up {}", running.pid());
                }
                MutationEvent::Finished { status: ended, .. } => {
                    status = Some(ended);
                    break;
                }
                MutationEvent::Deadline => break,
                _ => {}
            }
        }
        println!("{NS_SAID} ended {status:?}");
        // Until the test's `SIGKILL`.
        loop {
            std::thread::park();
        }
    }

    /// `ns_intermediate` on `scratch`, under `unshare --user
    /// --map-root-user`, with its pidfd and its two streams.
    fn ns_start(scratch: &Path) -> (std::process::Child, OwnedFd, [OwnedFd; 2]) {
        use crate::test_support::child;
        let module = module_path!().split_once("::").unwrap().1;
        let mut helper = super::super::ChildCommand::new("/usr/bin/unshare")
            .args(["--user", "--map-root-user", "--"])
            .arg(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                &format!("{module}::ns_intermediate"),
                "--nocapture",
                "--test-threads=1",
            ])
            .env(NS_SCRATCH_VAR, scratch)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let pidfd = child::pidfd(&helper);
        let stdout = helper.stdout.take().unwrap().into();
        let stderr = helper.stderr.take().unwrap().into();
        (helper, pidfd, [stdout, stderr])
    }

    /// The words after `ns-said <word> ` in what the intermediate said,
    /// once that line is whole.
    fn ns_word(said: &[Vec<u8>], word: &str) -> Option<String> {
        let text = std::str::from_utf8(&said[0]).ok()?;
        let (_, rest) = text.split_once(&format!("{NS_SAID} {word} "))?;
        let (line, _) = rest.split_once('\n')?;
        Some(line.to_string())
    }

    /// Reads the intermediate until it said `ns-said <word>`, or why it
    /// could not start the base commit; panics with all it said otherwise.
    fn ns_wait_for(
        helper: &mut std::process::Child,
        pidfd: &OwnedFd,
        streams: &[OwnedFd; 2],
        word: &str,
    ) -> String {
        use crate::test_support::child;
        use std::os::fd::AsFd;
        let bound = Duration::from_secs(30);
        let (said, read) = child::read_until(
            &[streams[0].as_fd(), streams[1].as_fd()],
            std::time::Instant::now() + bound,
            |said| ns_word(said, word).is_some() || ns_word(said, "refused").is_some(),
        );
        match (read, ns_word(&said, word)) {
            (child::Read::Enough, Some(words)) => words,
            _ => {
                child::kill(helper, pidfd.as_fd());
                panic!(
                    "the base commit did not get to `{word}` in a user namespace (unprivileged \
                     user namespaces and a new procfs are required, never skipped); the \
                     intermediate said: {}",
                    child::said_text(&said)
                );
            }
        }
    }

    /// The mount points at or under `here` in `mountinfo`.
    fn mounts_under(mountinfo: &str, here: &Path) -> Vec<String> {
        let here = here.to_str().unwrap();
        mountinfo
            .lines()
            .filter_map(|line| line.split(' ').nth(4))
            .filter(|point| *point == here || point.starts_with(&format!("{here}/")))
            .map(str::to_owned)
            .collect()
    }

    #[test]
    #[cfg_attr(
        not(debug_assertions),
        ignore = "needs unprivileged user namespaces, which a package build may lack: run by the \
                  gate's base namespace step"
    )]
    fn the_base_commit_runs_as_pid_1_with_its_own_proc_and_six_dev_nodes() {
        use crate::test_support::child;
        use std::os::fd::AsFd;
        let scratch = ns_scratch(
            "process-aur-ns",
            "ls -l \"$base/proc/$$/fd\" > \"$report.fd\" 2>&1\n\
             {\n\
             echo \"pid $$\"\n\
             grep -E '^(Name|NSpid):' \"$base/proc/1/status\"\n\
             grep \" $base/\" /proc/self/mountinfo\n\
             stat -c 'node %n|%F|%t|%T' \"$base\"/dev/*\n\
             } > \"$report\" 2>&1\n\
             echo up",
        );
        let here = scratch.path().join("base");
        let (mut helper, pidfd, streams) = ns_start(scratch.path());
        let ended = ns_wait_for(&mut helper, &pidfd, &streams, "ended");
        child::kill(&mut helper, pidfd.as_fd());
        assert_eq!(ended, "Some(Code(0))", "the stand-in's end");
        let report = std::fs::read_to_string(scratch.path().join("report")).unwrap();
        let lines: Vec<&str> = report.lines().collect();
        // PID 1 of its own namespace, as its own procfs says too: its pid
        // 1 is the stand-in, at no other level.
        assert!(lines.contains(&"pid 1"), "{report}");
        let said = |field: &str, value: &str| {
            lines
                .iter()
                .any(|line| line.split_whitespace().eq([field, value]))
        };
        assert!(
            said("Name:", "pacman") && said("NSpid:", "1"),
            "not PID 1 of a new PID namespace: {report}"
        );
        // A new procfs, hidepid=invisible, on <Base>/proc; a tmpfs on
        // <Base>/dev; the six nodes bound in it; nothing else.
        let proc_point = here.join("proc");
        let mounted: Vec<(&str, &str)> = lines
            .iter()
            .filter_map(|line| {
                let (head, tail) = line.split_once(" - ")?;
                Some((head.split(' ').nth(4)?, tail))
            })
            .collect();
        let at = |point: &Path| {
            mounted
                .iter()
                .filter(|(at, _)| Path::new(at) == point)
                .map(|(_, tail)| *tail)
                .collect::<Vec<_>>()
        };
        let proc_mounts = at(&proc_point);
        assert!(
            matches!(&proc_mounts[..], [tail] if tail.starts_with("proc ")
                && tail.split(' ').nth(2).unwrap().split(',').any(|o| o == "hidepid=invisible")),
            "<Base>/proc: {proc_mounts:?} in {report}"
        );
        assert!(
            matches!(&at(&here.join("dev"))[..], [tail] if tail.starts_with("tmpfs ")),
            "<Base>/dev: {report}"
        );
        let mut nodes: Vec<(String, u32, u32)> = lines
            .iter()
            .filter_map(|line| line.strip_prefix("node "))
            .map(|node| {
                let fields: Vec<&str> = node.split('|').collect();
                assert_eq!(fields[1], "character special file", "{node}");
                let name = Path::new(fields[0]).file_name().unwrap();
                (
                    name.to_str().unwrap().to_string(),
                    u32::from_str_radix(fields[2], 16).unwrap(),
                    u32::from_str_radix(fields[3], 16).unwrap(),
                )
            })
            .collect();
        nodes.sort();
        let mut expected: Vec<(String, u32, u32)> = BASE_DEV_NODES
            .iter()
            .map(|(name, _, major, minor)| (name.to_str().unwrap().to_string(), *major, *minor))
            .collect();
        expected.sort();
        assert_eq!(nodes, expected, "<Base>/dev: {report}");
        let below_dev = mounted
            .iter()
            .filter(|(at, _)| Path::new(at).starts_with(here.join("dev")))
            .count();
        assert_eq!(below_dev, 1 + BASE_DEV_NODES.len(), "{report}");
        assert_eq!(mounted.len(), 2 + BASE_DEV_NODES.len(), "{report}");
        // No pidfd and no base folder reached the program: only its 0, 1
        // and 2, and the script the shell reads.
        let fds = std::fs::read_to_string(scratch.path().join("report.fd")).unwrap();
        let held: Vec<(&str, &str)> = fds
            .lines()
            .filter_map(|line| line.split_once(" -> "))
            .filter_map(|(head, to)| Some((head.split_whitespace().last()?, to)))
            .collect();
        let numbers: Vec<&str> = held.iter().map(|(fd, _)| *fd).collect();
        assert_eq!(
            numbers.get(..3),
            Some(&["0", "1", "2"][..]),
            "the stand-in holds: {fds}"
        );
        assert!(numbers.len() <= 4, "the stand-in holds: {fds}");
        assert!(
            held.iter()
                .all(|(_, to)| !to.contains("pidfd") && !Path::new(to).starts_with(&here)),
            "the stand-in holds: {fds}"
        );
        // Nothing left in the host's table, once it ended.
        let mountinfo = std::fs::read_to_string("/proc/self/mountinfo").unwrap();
        assert_eq!(mounts_under(&mountinfo, &here), Vec::<String>::new());
        assert!(!here.join("dev/null").exists());
    }

    #[test]
    #[cfg_attr(
        not(debug_assertions),
        ignore = "needs unprivileged user namespaces, which a package build may lack: run by the \
                  gate's base namespace step"
    )]
    fn the_base_commit_in_its_namespaces_dies_with_a_killed_helper() {
        use crate::test_support::child;
        use std::os::fd::AsFd;
        let scratch = ns_scratch("process-aur-ns-kill", "echo up\nsleep 30");
        let here = scratch.path().join("base");
        let (mut helper, pidfd, streams) = ns_start(scratch.path());
        let pid: i32 = ns_wait_for(&mut helper, &pidfd, &streams, "up")
            .parse()
            .unwrap();
        // Taken while the helper still holds it unreaped: its child.
        let pacman = rustix::process::pidfd_open(
            rustix::process::Pid::from_raw(pid).unwrap(),
            rustix::process::PidfdFlags::empty(),
        )
        .unwrap();
        pidfd_send_signal(&pidfd, Signal::KILL).unwrap();
        assert!(
            child::ended_by(
                pidfd.as_fd(),
                std::time::Instant::now() + Duration::from_secs(10)
            ),
            "the helper outlived its SIGKILL"
        );
        helper.wait().unwrap();
        let ended = child::ended_by(
            pacman.as_fd(),
            std::time::Instant::now() + Duration::from_secs(10),
        );
        if !ended {
            // By its pidfd: never another process.
            let _ = pidfd_send_signal(&pacman, Signal::KILL);
        }
        assert!(ended, "the base commit outlived the helper");
        let mountinfo = std::fs::read_to_string("/proc/self/mountinfo").unwrap();
        assert_eq!(mounts_under(&mountinfo, &here), Vec::<String>::new());
    }

    /// A stand-in pacman running `body`, which says `up` once it is ready.
    fn pacman_stand_in(base: &Path, body: &str) {
        let path = base.join(Program::Pacman.path().trim_start_matches('/'));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        crate::test_support::write_executable(
            &path,
            format!("#!/bin/sh\n{body}\n").as_bytes(),
            0o755,
        );
    }

    /// Reads `running` to its end, within 20 s.
    fn finished(running: &mut RunningMutation) -> crate::process::ExitKind {
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        loop {
            match running.next(&[], Some(deadline)).unwrap() {
                MutationEvent::Finished { status, .. } => return status,
                MutationEvent::Deadline => panic!("it did not end"),
                _ => {}
            }
        }
    }

    /// The base commit's thread waits for pacman: pacman, killed when that
    /// thread ends, runs to its own end, well after its start returned.
    #[test]
    fn the_base_commit_runs_to_its_end_while_its_thread_waits() {
        let base = crate::test_support::Scratch::new("process-aur-base");
        pacman_stand_in(base.path(), "echo up\nsleep 0.5\nexit 3");
        let exec = Exec::stand_in(base.path());
        let mut running = exec
            .start_base_commit(&base_mutation(Stage::BaseCommit), mounts(base.path()))
            .unwrap();
        assert_eq!(finished(&mut running), crate::process::ExitKind::Code(3));
    }

    /// A stop of the base commit ends in SIGKILL: a pacman that ignores
    /// its SIGINT (as PID 1 does before its handler is in place) is killed
    /// once the bound passed, and a dropped one at once.
    #[test]
    fn a_stopped_base_commit_ends_in_sigkill() {
        let base = crate::test_support::Scratch::new("process-aur-base-stop");
        pacman_stand_in(
            base.path(),
            "trap '' INT HUP\necho up\nwhile :; do sleep 0.05; done",
        );
        let exec = Exec::stand_in(base.path());
        let start = || {
            exec.start_base_commit(&base_mutation(Stage::BaseCommit), mounts(base.path()))
                .unwrap()
                .with_kill_after(Duration::from_millis(300))
        };
        // Its trap in place: it said `up`.
        let up = |running: &mut RunningMutation| {
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            loop {
                match running.next(&[], Some(deadline)).unwrap() {
                    MutationEvent::Output { .. } => break,
                    MutationEvent::Deadline => panic!("pacman's stand-in said nothing"),
                    MutationEvent::Finished { status, .. } => panic!("it ended: {status:?}"),
                    MutationEvent::Ready(_) => {}
                }
            }
        };
        let mut running = start();
        up(&mut running);
        let sent = std::time::Instant::now();
        running.interrupt().unwrap();
        assert_eq!(
            finished(&mut running),
            crate::process::ExitKind::Signal(libc::SIGKILL)
        );
        assert!(sent.elapsed() >= Duration::from_millis(300));
        // Dropped while it runs: killed and reaped, never waited on forever.
        let mut running = start();
        up(&mut running);
        // Taken while it is not reaped: the test's own way to end it.
        let pidfd = rustix::process::pidfd_open(
            rustix::process::Pid::from_raw(running.pid() as i32).unwrap(),
            rustix::process::PidfdFlags::empty(),
        )
        .unwrap();
        let (done, dropped) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            drop(running);
            let _ = done.send(());
        });
        if dropped.recv_timeout(Duration::from_secs(10)).is_err() {
            let _ = pidfd_send_signal(&pidfd, Signal::KILL);
            panic!("the drop waited on a pacman that ignores SIGINT");
        }
    }

    /// The main thread is the one whose id is the process's; a thread made
    /// by the process is never it.
    #[test]
    fn only_the_thread_with_the_process_id_is_the_main_one() {
        let pid = |raw| rustix::process::Pid::from_raw(raw).unwrap();
        assert!(on_main_thread(pid(42), pid(42)));
        assert!(!on_main_thread(pid(43), pid(42)));
        let process = rustix::process::getpid();
        let made = std::thread::scope(|scope| {
            scope
                .spawn(|| on_main_thread(rustix::thread::gettid(), process))
                .join()
                .unwrap()
        });
        assert!(!made, "a thread of this process was taken for its main one");
    }

    /// A runner held to the rule starts neither a container nor pasta from a
    /// thread that is not the main one, and says why before it looks for the
    /// program. The call is made from a thread of its own, never the
    /// caller's; the runner is a stand-in, so no real program can start even
    /// were the rule broken (the stand-ins are there: it would then run).
    #[test]
    fn a_container_or_pasta_is_refused_from_a_worker_thread() {
        let base = crate::test_support::Scratch::new("process-aur-thread");
        term_stand_in(base.path(), Program::Pasta);
        term_stand_in(base.path(), Program::SystemdRun);
        let exec = Exec::stand_in_main_thread_only(base.path());
        let id = death_id();
        let limits = crate::helper::aur::build::limits::Limits::compute(16 << 30, 8).unwrap();
        let container = crate::helper::aur::build::container::signed(
            &id,
            crate::helper::aur::build::container::SignedStep::Init,
            limits,
        );
        let (pasta_end, container_end) = std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    (
                        exec.start_pasta(&pasta::argv(&id, Linked::Fetch))
                            .map(|_| ()),
                        exec.start_container(&container).map(|_| ()),
                    )
                })
                .join()
                .unwrap()
        });
        for end in [pasta_end, container_end] {
            assert!(
                matches!(&end, Err(ExecError::Refused(why)) if why.contains("main thread")),
                "{end:?}"
            );
        }
    }

    /// A sandbox with the committed stand-ins for nft and pasta, and its
    /// scenario folder.
    fn fixtures() -> crate::test_support::Scratch {
        let base = crate::test_support::Scratch::new("process-aur-fixtures");
        for (fake, program) in [
            ("fake-nft", Program::Nft),
            ("fake-pasta", Program::Pasta),
            ("fake-unshare", Program::Unshare),
        ] {
            let to = base.path().join(program.path().trim_start_matches('/'));
            std::fs::create_dir_all(to.parent().unwrap()).unwrap();
            // A hard link, so no test holds the stand-in open for writing.
            crate::test_support::place_fixture(
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("tests/fixtures")
                    .join(fake),
                &to,
            );
        }
        std::fs::create_dir(base.path().join("fake")).unwrap();
        base
    }

    #[test]
    fn fake_nft_takes_the_load_and_the_listing_only() {
        let base = fixtures();
        let fake = base.path().join("fake");
        std::fs::write(fake.join("nft.listing"), "{\"nftables\":[]}").unwrap();
        let exec = Exec::stand_in(base.path());
        assert!(exec
            .nft_load("table inet x {}\n")
            .unwrap()
            .status
            .is_success());
        assert_eq!(
            std::fs::read_to_string(fake.join("nft.ruleset")).unwrap(),
            "table inet x {}\n"
        );
        assert_eq!(exec.nft_list().unwrap().stdout, b"{\"nftables\":[]}");
        std::fs::write(fake.join("nft.load-exit"), "1").unwrap();
        assert!(!exec.nft_load("").unwrap().status.is_success());
        assert_eq!(
            std::fs::read_to_string(fake.join("nft.log")).unwrap(),
            "-f - \n-j list table inet hyprnux_aurbuild \n-f - \n"
        );
    }

    #[test]
    fn fake_pasta_takes_the_build_argv_and_stops_on_its_signal() {
        let base = fixtures();
        let id = BuildId::new(
            "0123456789abcdef0123456789abcdef"
                .parse::<TransactionId>()
                .unwrap(),
        )
        .unwrap();
        let exec = Exec::stand_in(base.path());
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let mut running = exec.start_pasta(&pasta::argv(&id, Linked::Fetch)).unwrap();
        loop {
            match running.next(&[], Some(deadline)).unwrap() {
                MutationEvent::Output { bytes, .. } => {
                    assert_eq!(bytes, b"up\n");
                    break;
                }
                MutationEvent::Finished { status, .. } => panic!("fake-pasta ended: {status:?}"),
                MutationEvent::Deadline => panic!("fake-pasta said nothing"),
                _ => {}
            }
        }
        running.terminate().unwrap();
        loop {
            match running.next(&[], Some(deadline)).unwrap() {
                MutationEvent::Finished { status, .. } => {
                    assert!(status.is_success(), "{status:?}");
                    break;
                }
                MutationEvent::Deadline => panic!("fake-pasta did not stop"),
                _ => {}
            }
        }
    }

    /// pasta's liveness: a running pasta has not exited, one that ended
    /// has, read with no wait.
    #[test]
    fn pasta_s_liveness_is_read_without_a_wait() {
        let base = fixtures();
        let id = BuildId::new(
            "0123456789abcdef0123456789abcdef"
                .parse::<TransactionId>()
                .unwrap(),
        )
        .unwrap();
        let exec = Exec::stand_in(base.path());
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let mut running = exec.start_pasta(&pasta::argv(&id, Linked::Fetch)).unwrap();
        // fake-pasta says its argv once started, then waits for a signal.
        match running.next(&[], Some(deadline)).unwrap() {
            MutationEvent::Output { .. } => {}
            other => panic!("fake-pasta: {other:?}"),
        }
        assert!(!running.has_exited().unwrap());
        let pidfd = running.pidfd_copy().unwrap();
        running.terminate().unwrap();
        let mut fds = [rustix::event::PollFd::new(
            &pidfd,
            rustix::event::PollFlags::IN,
        )];
        let wait = super::super::time_left(deadline, std::time::Instant::now());
        assert_eq!(rustix::event::poll(&mut fds, Some(&wait)).unwrap(), 1);
        assert!(running.has_exited().unwrap());
        assert!(running.has_exited().unwrap());
    }

    /// The namespace maker starts with its one argv, as the account it is
    /// given, its stdin a pipe the caller holds.
    #[test]
    fn the_netns_maker_takes_its_one_argv() {
        let base = fixtures();
        let exec = Exec::stand_in(base.path());
        let me = RunAs {
            uid: rustix::process::getuid().as_raw(),
            gid: rustix::process::getgid().as_raw(),
        };
        std::fs::write(base.path().join("fake/unshare.dry"), "").unwrap();
        let mut maker = exec.start_netns_maker(me).unwrap();
        drop(maker.take_stdin().unwrap());
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            match maker.next(&[], Some(deadline)).unwrap() {
                MutationEvent::Finished { status, .. } => {
                    assert!(status.is_success(), "{status:?}");
                    break;
                }
                MutationEvent::Deadline => panic!("fake-unshare did not end"),
                _ => {}
            }
        }
        assert_eq!(
            std::fs::read_to_string(base.path().join("fake/unshare.log")).unwrap(),
            "--user --net -- /usr/bin/cat \n"
        );
        assert_eq!(NETNS_MAKER_ARGS, ["--user", "--net", "--", "/usr/bin/cat"]);
    }

    /// Any other argv: exit 64, nothing done.
    #[test]
    fn fake_nft_and_pasta_refuse_another_argv() {
        let base = fixtures();
        #[allow(clippy::disallowed_methods)] // the stand-ins themselves, run directly
        let run = |program: Program, args: &[&str]| {
            std::process::Command::new(base.path().join(program.path().trim_start_matches('/')))
                .args(args)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .unwrap()
                .code()
        };
        assert_eq!(run(Program::Nft, &["list", "ruleset"]), Some(64));
        assert_eq!(run(Program::Nft, &["-f", "/etc/nftables.conf"]), Some(64));
        let id = "0123456789abcdef0123456789abcdef";
        let args: Vec<String> = pasta::argv(
            &BuildId::new(id.parse::<TransactionId>().unwrap()).unwrap(),
            Linked::Fetch,
        )
        .args()
        .to_vec();
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        for (at, other) in [
            (1, "/proc/1/ns/user"),
            (3, "/proc/1/ns/net"),
            (
                3,
                "/run/hyprnux-store/0123456789abcdef0123456789abcdef/optin-1.netns",
            ),
            // The checker's account, not pasta's.
            (5, "hyprnux-aurbuild"),
            // Port forwarding.
            (9, "auto"),
        ] {
            let mut changed = args.clone();
            changed[at] = other;
            assert_eq!(run(Program::Pasta, &changed), Some(64), "{changed:?}");
        }
        // Without the user namespace: the argv without the namespace.
        assert_eq!(run(Program::Pasta, &args[2..]), Some(64));
        assert!(!base.path().join("fake/nft.ruleset").exists());
    }
}
