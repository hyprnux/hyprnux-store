//! What a root helper killed outright left of its build, swept by the next
//! build at B2 (`docs/privileged-helper.md` section 9.2), once it holds the
//! machine-wide build lock: before it, another helper's build could be
//! running, and what it made is its own. With the lock, no other build
//! runs, and this one has made nothing yet but its folders.
//!
//! 1. **Scopes.** `systemctl list-units … -- hyprnux-store-build-*`
//!    ([`Exec::build_scopes`]). A listed name is stopped
//!    ([`Exec::stop_left_scope`]) only when it is exactly the scope name of
//!    a build id and a step, made again from them, and not this build's.
//!    Anything else listed is left.
//! 2. **pasta**, which runs in no scope. While a pasta runs, its build's run
//!    folder holds a record of it ([`record_pasta`]): `pasta-<pid>`, root
//!    0600, the process's start time (`/proc/<pid>/stat`), removed once it
//!    was stopped ([`forget_pasta`]). A record's process is killed
//!    (`SIGKILL` through a pidfd) only while that pid still names the
//!    process that started at that time; a record of a process that is gone
//!    is removed. No process is ever looked for by its name.
//! 3. **Holders**: `fetch.netns` and `optin-<n>.netns`, and those of the
//!    user namespaces that own them, `fetch.userns` and `optin-<n>.userns`,
//!    unmounted (never lazily) and removed.
//!
//! **Who sweeps.** The build at B2, under the build lock it just took; and
//! `install_aur` at its start ([`sweep_idle`]), under the same lock, taken
//! only when no build holds it: a build that runs owns its traces, and no
//! verb sweeps them. Without it, a pasta left by a killed helper would live
//! until the next boot when no build follows.
//!
//! A run folder is looked into only when its name is a run folder's and not
//! this build's, it is a folder of root reached without a link, and it has
//! a record or a holder; it is then worked on under its run lock, taken
//! exclusively, or left when that lock is held. Nothing else in it is
//! touched.
//!
//! **Bounded**: [`SCOPES_MAX`] scopes, each stop within `systemctl`'s
//! limits; [`RUNS_MAX`] run folders; [`PASTA_WAIT`] per pasta killed.
//! **Silent** when nothing is left: what it returns is what it found.

use std::ffi::OsStr;
use std::io::Write;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::time::{Duration, Instant};

use rustix::event::{poll, PollFd, PollFlags, Timespec};
use rustix::fs::{AtFlags, FlockOperation, Mode, OFlags};
use rustix::io::Errno;
use rustix::process::{pidfd_open, pidfd_send_signal, Pid, PidfdFlags, Signal};

use super::folders;
use super::paths;
use super::step::{BuildId, Step, BUILD_ID_LEN};
use crate::helper::aur::protocol::{NodeIndex, MAX_NODES};
use crate::helper::root::{check_dir, open_dir_at, DirRefused, HelperRoot};
use crate::helper::run_dir::{is_run_name, names, read_file, still_there, FILE_MODE};
use crate::process::{Exec, ExitKind};

/// The most scopes one sweep stops: a build has at most 33 steps.
pub const SCOPES_MAX: usize = 64;
/// The most run folders one sweep looks into.
pub const RUNS_MAX: usize = 256;
/// How long a killed pasta gets to be gone.
pub const PASTA_WAIT: Duration = Duration::from_secs(5);
/// A pasta record's name before its pid.
pub const PASTA_RECORD: &str = "pasta-";
/// The largest record read: one number.
const RECORD_MAX: u64 = 32;

/// How a holder is unmounted: [`system_unmount`] but in a test.
pub type Unmount = fn(&Path) -> rustix::io::Result<()>;

/// `umount2(path, UMOUNT_NOFOLLOW)`: never lazily, never through a link.
pub fn system_unmount(path: &Path) -> rustix::io::Result<()> {
    rustix::mount::unmount(path, rustix::mount::UnmountFlags::NOFOLLOW)
}

/// The sweep of a verb that is not a build, under the build lock when no
/// build holds it: [`sweep`] with no build of its own, which is what a
/// build's lock stands for. Empty, and nothing touched, while a build runs.
pub fn sweep_idle(exec: &Exec, root: &HelperRoot, unmount: Unmount) -> Vec<String> {
    match folders::idle_lock(root) {
        Some(_lock) => sweep(exec, root, None, unmount),
        None => Vec::new(),
    }
}

/// The sweep: what it found and did, one line each; empty when nothing
/// was left. `own` is the build that sweeps, whose traces are left; the
/// caller holds the build lock.
pub fn sweep(
    exec: &Exec,
    root: &HelperRoot,
    own: Option<&BuildId>,
    unmount: Unmount,
) -> Vec<String> {
    let mut said = Vec::new();
    scopes(exec, own, &mut said);
    runs(root, own, unmount, &mut said);
    said
}

/// Step 1.
fn scopes(exec: &Exec, own: Option<&BuildId>, said: &mut Vec<String>) {
    let listed = match exec.build_scopes() {
        Ok(listed) if listed.status.is_success() => listed,
        Ok(listed) => {
            said.push(format!(
                "listing the build scopes ended {:?}",
                listed.status
            ));
            return;
        }
        Err(why) => {
            said.push(format!("listing the build scopes: {why}"));
            return;
        }
    };
    let mut left: Vec<(BuildId, Step)> = Vec::new();
    for line in listed.stdout.split(|&byte| byte == b'\n') {
        let Some(name) = line
            .split(u8::is_ascii_whitespace)
            .find(|word| !word.is_empty())
            .and_then(|word| std::str::from_utf8(word).ok())
        else {
            continue;
        };
        if let Some(scope) = left_scope(name).filter(|(id, _)| Some(id) != own) {
            if !left.contains(&scope) {
                left.push(scope);
            }
        }
    }
    if left.len() > SCOPES_MAX {
        said.push(format!(
            "{} build scopes left, {SCOPES_MAX} stopped",
            left.len()
        ));
    }
    for (id, step) in left.into_iter().take(SCOPES_MAX) {
        let unit = paths::scope(&id, step);
        match exec.stop_left_scope(&id, step) {
            // 5: no longer loaded.
            Ok(out) if matches!(out.status, ExitKind::Code(0 | 5)) => {
                said.push(format!("stopped {unit}, left by a killed helper"));
            }
            Ok(out) => said.push(format!("stopping {unit} ended {:?}", out.status)),
            Err(why) => said.push(format!("stopping {unit}: {why}")),
        }
    }
}

/// A build scope's id and step, when `name` is exactly the scope name made
/// from them.
fn left_scope(name: &str) -> Option<(BuildId, Step)> {
    let rest = name
        .strip_prefix("hyprnux-store-build-")?
        .strip_suffix(".scope")?;
    let (id, step) = rest.split_at_checked(BUILD_ID_LEN)?;
    let id = BuildId::new(id.parse().ok()?)?;
    let step = step_named(step.strip_prefix('-')?)?;
    (paths::scope(&id, step) == name).then_some((id, step))
}

/// The step whose [`Step::name`] is `name`.
fn step_named(name: &str) -> Option<Step> {
    std::iter::once(Step::Init)
        .chain((0..MAX_NODES).filter_map(NodeIndex::new).flat_map(|n| {
            [
                Step::Prep(n),
                Step::Fetch(n),
                Step::Evaluate(n),
                Step::Build(n),
            ]
        }))
        .find(|step| step.name() == name)
}

/// A holder's name in a run folder: `fetch.netns` or `optin-<n>.netns`,
/// or the user namespace's that owns one, `….userns`.
fn is_holder(name: &str) -> bool {
    ["netns", "userns"].iter().any(|kind| {
        name == format!("fetch.{kind}")
            || (0..MAX_NODES)
                .filter_map(NodeIndex::new)
                .any(|node| name == format!("optin-{}.{kind}", node.get()))
    })
}

/// A pasta record's pid: `pasta-<pid>`, the pid written as it is, in
/// digits only: a sign makes no pid (`Pid` takes no negative number).
fn record_pid(name: &str) -> Option<Pid> {
    let digits = name.strip_prefix(PASTA_RECORD)?;
    if !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let pid: i32 = digits.parse().ok()?;
    if pid.to_string() != digits {
        return None;
    }
    Pid::from_raw(pid)
}

/// Steps 2 and 3, in every run folder but this build's.
fn runs(root: &HelperRoot, own: Option<&BuildId>, unmount: Unmount, said: &mut Vec<String>) {
    let base_here = root.base().join(&paths::RUN_DIR[1..]);
    let base = match root.open_dir(Path::new(paths::RUN_DIR)) {
        Ok(base) => base,
        Err(DirRefused::Missing(_)) => return,
        Err(why) => {
            said.push(format!("the run folders: {why}"));
            return;
        }
    };
    let entries = match names(base.as_fd()) {
        Ok(entries) => entries,
        Err(errno) => {
            said.push(format!("{}: {errno}", base_here.display()));
            return;
        }
    };
    let mut looked = 0;
    for name in entries {
        let bytes = name.as_bytes();
        if !is_run_name(bytes) || own.is_some_and(|own| bytes == own.as_str().as_bytes()) {
            continue;
        }
        if looked == RUNS_MAX {
            said.push(format!("more than {RUNS_MAX} run folders, the rest left"));
            return;
        }
        looked += 1;
        let os = OsStr::from_bytes(bytes);
        run(root, base.as_fd(), os, &base_here.join(os), unmount, said);
    }
}

/// One run folder, `here`.
fn run(
    root: &HelperRoot,
    base: BorrowedFd<'_>,
    name: &OsStr,
    here: &Path,
    unmount: Unmount,
    said: &mut Vec<String>,
) {
    // Not a folder of root reached without a link: not a run folder.
    let Ok(dir) = open_dir_at(base, name, here) else {
        return;
    };
    let Ok(stat) = check_dir(&dir, here, root.owner()) else {
        return;
    };
    let Ok(entries) = names(dir.as_fd()) else {
        return;
    };
    let entries: Vec<&str> = entries
        .iter()
        .filter_map(|entry| entry.to_str().ok())
        .collect();
    let records: Vec<(&str, Pid)> = entries
        .iter()
        .filter_map(|&entry| record_pid(entry).map(|pid| (entry, pid)))
        .collect();
    let holders: Vec<&str> = entries
        .iter()
        .copied()
        .filter(|entry| is_holder(entry))
        .collect();
    if records.is_empty() && holders.is_empty() {
        return;
    }
    match rustix::fs::flock(&dir, FlockOperation::NonBlockingLockExclusive) {
        Ok(()) => {}
        Err(Errno::WOULDBLOCK) => {
            said.push(format!("{}: in use, left", here.display()));
            return;
        }
        Err(errno) => {
            said.push(format!("{}: {errno}", here.display()));
            return;
        }
    }
    if still_there(base, name, &stat, here).is_err() {
        return;
    }
    // pasta first: a holder is still in use while its pasta runs.
    for (record, pid) in records {
        said.push(kill_recorded(&dir, here, record, pid, root.owner()));
    }
    for holder in holders {
        let path = here.join(holder);
        let removed = match unmount(&path) {
            // Not a mount point: the bind never happened, or is gone.
            Ok(()) | Err(Errno::INVAL) | Err(Errno::NOENT) => {
                match rustix::fs::unlinkat(&dir, holder, AtFlags::empty()) {
                    Ok(()) | Err(Errno::NOENT) => Ok(()),
                    Err(errno) => Err(format!("removing it: {errno}")),
                }
            }
            Err(errno) => Err(format!("unmounting it: {errno}")),
        };
        said.push(match removed {
            Ok(()) => format!("removed the holder {}", path.display()),
            Err(why) => format!("{}: {why}", path.display()),
        });
    }
    let _ = rustix::fs::flock(&dir, FlockOperation::Unlock);
}

/// The record `record` of `pid` in `dir` (`here`): its process killed when
/// it is still the one recorded, then the record removed.
fn kill_recorded(dir: &OwnedFd, here: &Path, record: &str, pid: Pid, owner: u32) -> String {
    let path = here.join(record);
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
    let recorded = rustix::fs::openat(dir, record, flags, Mode::empty())
        .ok()
        .and_then(|fd| {
            let stat = rustix::fs::fstat(&fd).ok()?;
            read_file(fd, &stat, owner, FILE_MODE, RECORD_MAX)
        })
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .and_then(|text| text.trim_end().parse::<u64>().ok());
    let Some(recorded) = recorded else {
        return format!("{}: not a record, left", path.display());
    };
    let forget = |what: String| match rustix::fs::unlinkat(dir, record, AtFlags::empty()) {
        Ok(()) | Err(Errno::NOENT) => what,
        Err(errno) => format!("{what}; removing {}: {errno}", path.display()),
    };
    let pidfd = match pidfd_open(pid, PidfdFlags::empty()) {
        Ok(pidfd) => pidfd,
        Err(Errno::SRCH) => return forget(format!("pasta {pid:?} recorded, gone")),
        Err(errno) => return format!("{}: {errno}", path.display()),
    };
    // The pidfd names the process that had `pid` when it was opened; the
    // start time read after it is that process's only while it has not
    // ended in between, which `ended` checks after the read.
    let started = start_time(pid);
    if ended(pidfd.as_fd(), Duration::ZERO) {
        return forget(format!("pasta {pid:?} recorded, gone"));
    }
    if started != Some(recorded) {
        return forget(format!(
            "pasta {pid:?} recorded, the pid now another process's: left"
        ));
    }
    if let Err(errno) = pidfd_send_signal(&pidfd, Signal::KILL) {
        return format!("killing the pasta {pid:?} a killed helper left: {errno}");
    }
    if !ended(pidfd.as_fd(), PASTA_WAIT) {
        return format!("the pasta {pid:?} a killed helper left is still there");
    }
    forget(format!("killed the pasta {pid:?} a killed helper left"))
}

/// Whether the process of `pidfd` ends within `wait`.
fn ended(pidfd: BorrowedFd<'_>, wait: Duration) -> bool {
    let deadline = Instant::now() + wait;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let timeout = Timespec {
            tv_sec: left.as_secs() as _,
            tv_nsec: left.subsec_nanos() as _,
        };
        let mut fds = [PollFd::from_borrowed_fd(pidfd, PollFlags::IN)];
        match poll(&mut fds, Some(&timeout)) {
            Ok(0) if left.is_zero() => return false,
            Ok(0) | Err(Errno::INTR) => {}
            Ok(_) => return true,
            Err(_) => return false,
        }
    }
}

/// The start time of `pid`, in clock ticks since boot (`/proc/<pid>/stat`'s
/// 22nd field): with the pid, what names one process for as long as the
/// machine runs. `/run` does not outlive a boot.
fn start_time(pid: Pid) -> Option<u64> {
    let stat = std::fs::read(format!("/proc/{}/stat", pid.as_raw_nonzero())).ok()?;
    // The name, in parentheses, may hold anything: the fields start after
    // the last `)`, at the 3rd.
    let after = stat.iter().rposition(|&byte| byte == b')')?;
    let fields = std::str::from_utf8(&stat[after + 1..]).ok()?;
    fields.split_ascii_whitespace().nth(22 - 3)?.parse().ok()
}

/// Writes `pid`'s record in the run folder `run`: called once pasta
/// started, while the helper holds it unreaped (so the pid is still its).
pub fn record_pasta(run: BorrowedFd<'_>, pid: u32) -> std::io::Result<()> {
    let pid = i32::try_from(pid)
        .ok()
        .and_then(Pid::from_raw)
        .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::InvalidInput))?;
    let started = start_time(pid).ok_or_else(|| std::io::Error::from_raw_os_error(libc::ESRCH))?;
    let name = format!("{PASTA_RECORD}{}", pid.as_raw_nonzero());
    let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let fd = rustix::fs::openat(run, name.as_str(), flags, Mode::RUSR | Mode::WUSR)?;
    let written = rustix::fs::fchmod(&fd, Mode::from_raw_mode(FILE_MODE))
        .map_err(std::io::Error::from)
        .and_then(|()| writeln!(std::fs::File::from(fd), "{started}"));
    if written.is_err() {
        let _ = rustix::fs::unlinkat(run, name.as_str(), AtFlags::empty());
    }
    written
}

/// Removes `pid`'s record once its pasta was stopped; a record left behind
/// only names a process that is gone, which the sweep then removes.
pub fn forget_pasta(run: BorrowedFd<'_>, pid: u32) {
    let name = format!("{PASTA_RECORD}{pid}");
    let _ = rustix::fs::unlinkat(run, name.as_str(), AtFlags::empty());
}

#[cfg(test)]
mod tests;
