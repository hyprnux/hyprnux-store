//! The stage program's real [`Sys`]: the calls only a container can make
//! (`docs/privileged-helper.md` section 9.3). Nothing here reads the plan:
//! the steps (`src/helper/aur/stage/steps.rs`) decide, this file only
//! carries out.

use std::io::Read;
use std::os::fd::OwnedFd;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use rustix::event::{poll, PollFd, PollFlags, Timespec};
use rustix::fs::{AtFlags, CWD};
use rustix::process::{pidfd_open, pidfd_send_signal, Pid, PidfdFlags, Resource, Rlimit};
use rustix::thread::{CapabilitySet, CapabilitySets};

use crate::helper::aur::net::netlink::{Dump, NetlinkError, NetnsCookie, RouteSocket};
use crate::stage::argv::{Call, Output, User};
use crate::stage::mounts;
use crate::stage::seccomp::{self, Insn};
use crate::stage::steps::{Ran, Sys};
use crate::stage::{StageError, BUILD_UID};

/// `/proc/self/uid_map` is a few lines; more is not a map nspawn wrote.
const UID_MAP_MAX: u64 = 4096;
/// How long the killed processes have to go.
const KILL_WAIT: Duration = Duration::from_secs(5);
/// Rounds of kill and look: a process that forks while it is killed is
/// found by the next look.
const KILL_ROUNDS: usize = 8;

/// The container's own system.
pub struct System {
    /// The stage's filter, built once, before any fork.
    filter: Vec<libc::sock_filter>,
}

impl System {
    pub fn new() -> Self {
        Self {
            filter: seccomp::program()
                .iter()
                .map(|&Insn { code, jt, jf, k }| libc::sock_filter { code, jt, jf, k })
                .collect(),
        }
    }
}

impl Sys for System {
    fn uid_map(&mut self) -> Result<String, StageError> {
        let mut text = String::new();
        std::fs::File::open("/proc/self/uid_map")
            .and_then(|file| file.take(UID_MAP_MAX + 1).read_to_string(&mut text))
            .map_err(|why| StageError::io("/proc/self/uid_map", why))?;
        if text.len() as u64 > UID_MAP_MAX {
            return Err(StageError::Layout("/proc/self/uid_map".into()));
        }
        Ok(text)
    }

    fn network(&mut self) -> Result<(NetnsCookie, Dump), StageError> {
        let rtnetlink = |why: NetlinkError| StageError::Io(format!("rtnetlink: {why}"));
        let mut socket = RouteSocket::open().map_err(rtnetlink)?;
        let cookie = socket.netns_cookie().map_err(rtnetlink)?;
        let dump = socket.dump().map_err(rtnetlink)?;
        Ok((cookie, dump))
    }

    #[allow(clippy::disallowed_methods)] // the stage program's one place a process starts
    fn run(&mut self, call: &Call) -> Result<Ran, StageError> {
        let argv = call.argv();
        let mut command = Command::new(&argv[0]);
        command
            .args(&argv[1..])
            .env_clear()
            .envs(call.env.iter().map(|(name, value)| (name, value)))
            .current_dir(call.cwd)
            .stdin(Stdio::null())
            .stderr(Stdio::inherit())
            .stdout(match call.output {
                Output::Inherit => Stdio::inherit(),
                Output::Capture(_) => Stdio::piped(),
            });
        // SAFETY: the hook runs in the forked child before `exec` and makes
        // one raw system call: no allocation, no lock. First of the hooks,
        // before the filter below. Its failure fails the start: the program
        // inherits 0, 1 and 2 only, or does not run.
        unsafe { command.pre_exec(crate::cloexec::above_2) };
        if call.user == User::Build {
            // std's drop, as container root: `setgroups(0)`, `setgid`,
            // `setuid` (all three ids of each), before the hook below.
            command.uid(BUILD_UID).gid(BUILD_UID);
            let filter = self.filter.clone();
            // SAFETY: the hook runs in the forked child before `exec`. It
            // makes raw system calls only (rustix, and libc's `prctl`), on
            // memory allocated before the fork (`filter`): no allocation,
            // no lock.
            unsafe { command.pre_exec(move || confine(&filter)) };
        }
        let mut child = command
            .spawn()
            .map_err(|why| StageError::io(&argv[0], why))?;
        let stdout = match (call.output, child.stdout.take()) {
            (Output::Capture(max), Some(pipe)) => {
                let mut bytes = Vec::new();
                let read = pipe.take(max + 1).read_to_end(&mut bytes);
                if read.is_err() || bytes.len() as u64 > max {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(StageError::TooLarge(argv[..2.min(argv.len())].join(" ")));
                }
                bytes
            }
            _ => Vec::new(),
        };
        let status = child.wait().map_err(|why| StageError::io(&argv[0], why))?;
        Ok(Ran {
            ok: status.success(),
            stdout,
        })
    }

    fn chown_build(&mut self, path: &str) -> Result<(), StageError> {
        let id = BUILD_UID;
        rustix::fs::chownat(
            CWD,
            path,
            Some(rustix::process::Uid::from_raw(id)),
            Some(rustix::process::Gid::from_raw(id)),
            AtFlags::SYMLINK_NOFOLLOW,
        )
        .map_err(|why| StageError::io(path, why.into()))
    }

    fn kill_others(&mut self) -> Result<(), StageError> {
        for _ in 0..KILL_ROUNDS {
            let others = others()?;
            if others.is_empty() {
                return Ok(());
            }
            let pidfds: Vec<OwnedFd> = others
                .iter()
                .filter_map(|&pid| pidfd_open(pid, PidfdFlags::empty()).ok())
                .collect();
            for pidfd in &pidfds {
                // Gone already: nothing to do.
                let _ = pidfd_send_signal(pidfd, rustix::process::Signal::KILL);
            }
            wait_gone(&pidfds);
        }
        match others()?.len() {
            0 => Ok(()),
            left => Err(StageError::Processes(left)),
        }
    }

    fn bind_self(&mut self, path: &str) -> Result<(), StageError> {
        mounts::bind_self(path)
    }

    fn remount_ro(&mut self, path: &str) -> Result<(), StageError> {
        mounts::remount_ro(path)
    }

    fn remount_noexec(&mut self, path: &str) -> Result<(), StageError> {
        mounts::remount_noexec(path)
    }
}

/// The dropped child, before `exec`: no supplementary group left, no
/// capability in any set, the rlimits, `no_new_privs` and the filter, in
/// that order (the filter refuses nothing these need, but it goes last all
/// the same).
fn confine(filter: &[libc::sock_filter]) -> std::io::Result<()> {
    // SAFETY: a size of 0 asks the kernel for the count only and writes
    // nothing through the null pointer: one system call, no allocation.
    let groups = unsafe { libc::getgroups(0, std::ptr::null_mut()) };
    seccomp::no_groups_left(groups).map_err(std::io::Error::from_raw_os_error)?;
    rustix::thread::clear_ambient_capability_set()?;
    // `setuid` away from 0 empties the effective and permitted sets, not
    // the inheritable one: emptied here, then all three checked.
    let none = CapabilitySets {
        effective: CapabilitySet::empty(),
        permitted: CapabilitySet::empty(),
        inheritable: CapabilitySet::empty(),
    };
    rustix::thread::set_capabilities(None, none)?;
    let left = rustix::thread::capabilities(None)?;
    if !(left.effective.is_empty() && left.permitted.is_empty() && left.inheritable.is_empty()) {
        return Err(std::io::Error::from_raw_os_error(libc::EPERM));
    }
    for (resource, limit) in [
        (Resource::Cpu, seccomp::CPU_SECONDS),
        (Resource::Fsize, seccomp::FSIZE_BYTES),
        (Resource::Nofile, seccomp::NOFILE),
        (Resource::Core, seccomp::CORE_BYTES),
    ] {
        rustix::process::setrlimit(
            resource,
            Rlimit {
                current: Some(limit),
                maximum: Some(limit),
            },
        )?;
    }
    rustix::thread::set_no_new_privs(true)?;
    let program = libc::sock_fprog {
        len: u16::try_from(filter.len())
            .map_err(|_| std::io::Error::from_raw_os_error(libc::E2BIG))?,
        filter: filter.as_ptr().cast_mut(),
    };
    // SAFETY: `program` points at `filter`, which outlives the call; the
    // kernel copies the filter. rustix has no seccomp call.
    let done = unsafe {
        libc::prctl(
            libc::PR_SET_SECCOMP,
            libc::SECCOMP_MODE_FILTER,
            &program as *const libc::sock_fprog,
        )
    };
    if done == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

/// Every process of the container but its init (pid 1) and this one, a
/// zombie counting as gone (its parent reaps it).
fn others() -> Result<Vec<Pid>, StageError> {
    let own = std::process::id();
    let mut found = Vec::new();
    let entries = std::fs::read_dir("/proc").map_err(|why| StageError::io("/proc", why))?;
    for entry in entries {
        let entry = entry.map_err(|why| StageError::io("/proc", why))?;
        let Some(raw) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<u32>().ok())
        else {
            continue;
        };
        if raw == 1 || raw == own || is_zombie_or_gone(raw) {
            continue;
        }
        if let Some(pid) = i32::try_from(raw).ok().and_then(Pid::from_raw) {
            found.push(pid);
        }
    }
    Ok(found)
}

/// `/proc/<pid>/stat`'s state, after the command's closing parenthesis.
fn is_zombie_or_gone(pid: u32) -> bool {
    let Ok(stat) = std::fs::read(format!("/proc/{pid}/stat")) else {
        return true;
    };
    let Some(close) = stat.iter().rposition(|&byte| byte == b')') else {
        return false;
    };
    matches!(stat.get(close + 2), Some(b'Z' | b'X'))
}

/// Waits, at most [`KILL_WAIT`] in all, for every pidfd to say its process
/// ended.
fn wait_gone(pidfds: &[OwnedFd]) {
    let until = Instant::now() + KILL_WAIT;
    let mut waiting: Vec<&OwnedFd> = pidfds.iter().collect();
    while !waiting.is_empty() {
        let Some(left) = until.checked_duration_since(Instant::now()) else {
            return;
        };
        let timeout = Timespec {
            tv_sec: i64::try_from(left.as_secs()).unwrap_or(5),
            tv_nsec: left.subsec_nanos().into(),
        };
        let mut fds: Vec<PollFd<'_>> = waiting
            .iter()
            .map(|fd| PollFd::new(*fd, PollFlags::IN))
            .collect();
        match poll(&mut fds, Some(&timeout)) {
            Ok(0) => return,
            Ok(_) => {
                let ended: Vec<bool> = fds.iter().map(|fd| !fd.revents().is_empty()).collect();
                drop(fds);
                waiting = waiting
                    .into_iter()
                    .zip(ended)
                    .filter_map(|(fd, ended)| (!ended).then_some(fd))
                    .collect();
            }
            Err(rustix::io::Errno::INTR) => {}
            Err(_) => return,
        }
    }
}
