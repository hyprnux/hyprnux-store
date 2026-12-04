//! The user namespace that owns each build namespace
//! (`docs/privileged-helper.md` section 9.5, step 1).
//!
//! pasta runs as `hyprnux-aurnet` and holds its capabilities only in a user
//! namespace that account owns: given a network namespace that root's user
//! namespace owns, it could not join it. So each build namespace is made
//! inside a user namespace of its own:
//!
//! 1. [`make`] starts the maker ([`Exec::start_netns_maker`]) as
//!    `hyprnux-aurnet`: `unshare --user --net` makes both namespaces in one
//!    call, the user namespace first, so `hyprnux-aurnet` owns it and it
//!    owns the network namespace; `cat` then echoes the byte it is sent,
//!    which says both are there.
//! 2. Root maps it from outside ([`write_maps`]): `setgroups` `deny`, then
//!    `0 <aurnet> 1` for uids and gids alike, each read back. One id, no
//!    group: nothing else of the host is anyone there.
//! 3. The caller keeps both namespaces (the helper binds them on their
//!    holders), then the maker's stdin closes and it ends, bounded.
//! 4. [`facts`] reads what the kernel says of the kept namespaces, and
//!    [`check`] holds them to the rule: the user namespace owned by
//!    `hyprnux-aurnet` (`NS_GET_OWNER_UID`), a child of the helper's own
//!    (`NS_GET_PARENT`), and the owner of the network namespace
//!    (`NS_GET_USERNS`), which is not the host's. Any failure refuses
//!    (`network_setup`) before pasta starts.
//!
//! Root keeps every capability in a user namespace its own user namespace
//! is an ancestor of: it loads the table there and dumps the links, and the
//! containers join the network namespace from the host's user namespace,
//! never this one.

use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd};
use std::os::unix::fs::MetadataExt;
use std::time::{Duration, Instant};

use rustix::fs::{openat, Mode, OFlags, CWD};

use crate::process::{Exec, MutationEvent, RunAs, RunningMutation, Stream};

/// How long the maker gets for each of its two waits: its echo, its end.
pub const MAKER_WAIT: Duration = Duration::from_secs(5);

/// The most bytes of the maker's stderr kept for the log.
const SAID_MAX: usize = 512;

/// A namespace's identity on nsfs: its device and inode, for as long as
/// something holds it.
pub type NsId = (u64, u64);

/// What the kernel says of a user namespace and the network namespace it
/// should own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NsFacts {
    /// The user namespace, and its type (`NS_GET_NSTYPE`).
    pub userns: NsId,
    pub userns_type: i32,
    /// Its owner (`NS_GET_OWNER_UID`).
    pub owner_uid: u32,
    /// Its parent (`NS_GET_PARENT`).
    pub parent: NsId,
    /// The network namespace, its type, and the user namespace that owns
    /// it (`NS_GET_USERNS`).
    pub netns: NsId,
    pub netns_type: i32,
    pub netns_owner: NsId,
}

/// Why the namespaces are not the ones the rule asks for.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NotOwned {
    #[error("the user namespace holder holds no user namespace")]
    NotUserns,
    #[error("the network namespace holder holds no network namespace")]
    NotNetns,
    #[error("the user namespace's owner is uid {0}, not {1}")]
    Owner(u32, u32),
    #[error("the user namespace is the helper's own")]
    OwnUserns,
    #[error("the user namespace is not a child of the helper's")]
    Parent,
    #[error("another user namespace owns the network namespace")]
    NetnsOwner,
    #[error("the network namespace is the host's")]
    HostNetns,
}

/// The rule: a user namespace owned by `owner`, a child of `own_userns`
/// (the helper's), owning a network namespace that is not `host_netns`.
pub fn check(
    facts: &NsFacts,
    owner: u32,
    own_userns: NsId,
    host_netns: NsId,
) -> Result<(), NotOwned> {
    if facts.userns_type != libc::CLONE_NEWUSER {
        return Err(NotOwned::NotUserns);
    }
    if facts.netns_type != libc::CLONE_NEWNET {
        return Err(NotOwned::NotNetns);
    }
    if facts.owner_uid != owner {
        return Err(NotOwned::Owner(facts.owner_uid, owner));
    }
    if facts.userns == own_userns {
        return Err(NotOwned::OwnUserns);
    }
    if facts.parent != own_userns {
        return Err(NotOwned::Parent);
    }
    if facts.netns_owner != facts.userns {
        return Err(NotOwned::NetnsOwner);
    }
    if facts.netns == host_netns {
        return Err(NotOwned::HostNetns);
    }
    Ok(())
}

/// The identity of the namespace `fd` names.
pub fn id_of(fd: BorrowedFd<'_>) -> io::Result<NsId> {
    let stat = rustix::fs::fstat(fd)?;
    Ok((stat.st_dev as u64, stat.st_ino as u64))
}

/// The identity of the namespace at `path` (a holder, or `/proc/…/ns/…`).
pub fn id_at(path: &std::path::Path) -> io::Result<NsId> {
    let meta = std::fs::metadata(path)?;
    Ok((meta.dev(), meta.ino()))
}

/// A namespace ioctl that answers with a new descriptor
/// (`NS_GET_USERNS`, `NS_GET_PARENT`).
fn ns_fd(fd: BorrowedFd<'_>, request: libc::Ioctl) -> io::Result<OwnedFd> {
    // SAFETY: both requests take no argument and return a new descriptor
    // (close-on-exec) or -1; the descriptor is open for the call.
    let got = unsafe { libc::ioctl(fd.as_raw_fd(), request) };
    if got < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `got` is a descriptor the kernel just opened for this
    // process, owned by nothing else.
    Ok(unsafe { OwnedFd::from_raw_fd(got) })
}

/// `NS_GET_NSTYPE`: the `CLONE_NEW*` flag of the namespace `fd` names.
fn ns_type(fd: BorrowedFd<'_>) -> io::Result<i32> {
    // SAFETY: the request takes no argument and returns the type or -1;
    // the descriptor is open for the call.
    let got = unsafe { libc::ioctl(fd.as_raw_fd(), libc::NS_GET_NSTYPE) };
    if got < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(got)
}

/// `NS_GET_OWNER_UID`: the owner of the user namespace `fd` names.
fn owner_uid(fd: BorrowedFd<'_>) -> io::Result<u32> {
    let mut uid: libc::uid_t = 0;
    // SAFETY: the kernel writes one `uid_t` into `uid`, a live local of
    // this frame; the descriptor is open for the call.
    let got = unsafe {
        libc::ioctl(
            fd.as_raw_fd(),
            libc::NS_GET_OWNER_UID,
            std::ptr::addr_of_mut!(uid),
        )
    };
    if got < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(uid)
}

/// What the kernel says of the user namespace `userns` and the network
/// namespace `netns`.
pub fn facts(userns: BorrowedFd<'_>, netns: BorrowedFd<'_>) -> io::Result<NsFacts> {
    let userns_type = ns_type(userns)?;
    let netns_type = ns_type(netns)?;
    let owner_uid = if userns_type == libc::CLONE_NEWUSER {
        owner_uid(userns)?
    } else {
        u32::MAX
    };
    let parent = id_of(ns_fd(userns, libc::NS_GET_PARENT)?.as_fd())?;
    let netns_owner = id_of(ns_fd(netns, libc::NS_GET_USERNS)?.as_fd())?;
    Ok(NsFacts {
        userns: id_of(userns)?,
        userns_type,
        owner_uid,
        parent,
        netns: id_of(netns)?,
        netns_type,
        netns_owner,
    })
}

/// The helper's own user namespace.
pub fn own_userns() -> io::Result<NsId> {
    id_at(std::path::Path::new("/proc/self/ns/user"))
}

/// Writes `text` to `/proc/<pid>/<name>`, then reads it back.
fn write_proc(proc_dir: BorrowedFd<'_>, name: &str, text: &str) -> Result<String, String> {
    let fd = openat(
        proc_dir,
        name,
        OFlags::WRONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
        Mode::empty(),
    )
    .map_err(|why| format!("{name}: {why}"))?;
    let written =
        rustix::io::write(&fd, text.as_bytes()).map_err(|why| format!("{name}: {why}"))?;
    if written != text.len() {
        return Err(format!("{name}: a short write"));
    }
    drop(fd);
    let fd = openat(
        proc_dir,
        name,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
        Mode::empty(),
    )
    .map_err(|why| format!("{name}: {why}"))?;
    let mut buffer = [0u8; 256];
    let got = rustix::io::read(&fd, &mut buffer).map_err(|why| format!("{name}: {why}"))?;
    Ok(String::from_utf8_lossy(&buffer[..got]).into_owned())
}

/// Whether a map read back is exactly one line, `0 <id> 1`.
pub fn map_is(read: &str, id: u32) -> bool {
    let lines: Vec<&str> = read.lines().collect();
    let [line] = lines.as_slice() else {
        return false;
    };
    let fields: Vec<&str> = line.split_whitespace().collect();
    fields == ["0", id.to_string().as_str(), "1"]
}

/// Maps the user namespace of the maker `pid` from outside: `setgroups`
/// `deny` first (no group is ever set there), then `0 <uid> 1` and
/// `0 <gid> 1`, each read back.
pub fn write_maps(pid: u32, account: RunAs) -> Result<(), String> {
    let proc_dir = openat(
        CWD,
        format!("/proc/{pid}"),
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
        Mode::empty(),
    )
    .map_err(|why| format!("the maker's /proc: {why}"))?;
    let setgroups = write_proc(proc_dir.as_fd(), "setgroups", "deny")?;
    if setgroups.trim_end() != "deny" {
        return Err(format!("setgroups reads {setgroups:?}"));
    }
    let uid_map = write_proc(proc_dir.as_fd(), "uid_map", &format!("0 {} 1", account.uid))?;
    if !map_is(&uid_map, account.uid) {
        return Err(format!("uid_map reads {uid_map:?}"));
    }
    let gid_map = write_proc(proc_dir.as_fd(), "gid_map", &format!("0 {} 1", account.gid))?;
    if !map_is(&gid_map, account.gid) {
        return Err(format!("gid_map reads {gid_map:?}"));
    }
    Ok(())
}

/// The maker's stderr, cleaned and bounded, for the log.
fn keep_said(said: &mut String, bytes: &[u8]) {
    for c in String::from_utf8_lossy(bytes).chars() {
        if said.len() >= SAID_MAX {
            return;
        }
        said.push(if c.is_control() { ' ' } else { c });
    }
}

/// Waits for the maker's echo, until `deadline`.
fn echoed(maker: &mut RunningMutation, deadline: Instant) -> Result<(), String> {
    let mut said = String::new();
    loop {
        match maker
            .next(&[], Some(deadline))
            .map_err(|why| why.to_string())?
        {
            MutationEvent::Output {
                stream: Stream::Stdout,
                bytes,
                ..
            } if bytes.contains(&b'\n') => return Ok(()),
            MutationEvent::Output { bytes, .. } => keep_said(&mut said, &bytes),
            MutationEvent::Ready(_) => {}
            MutationEvent::Deadline => {
                return Err(format!(
                    "the namespace maker did not answer within {}s",
                    MAKER_WAIT.as_secs()
                ))
            }
            MutationEvent::Finished { status, .. } => {
                return Err(format!(
                    "the namespace maker ended {status:?}: {}",
                    said.trim()
                ))
            }
        }
    }
}

/// Waits for the maker's end once its stdin closed, until `deadline`: it
/// must end well.
fn ended(maker: &mut RunningMutation, deadline: Instant) -> Result<(), String> {
    loop {
        match maker
            .next(&[], Some(deadline))
            .map_err(|why| why.to_string())?
        {
            MutationEvent::Finished { status, .. } if status.is_success() => return Ok(()),
            MutationEvent::Finished { status, .. } => {
                return Err(format!("the namespace maker ended {status:?}"))
            }
            MutationEvent::Deadline => {
                return Err(format!(
                    "the namespace maker did not end within {}s",
                    MAKER_WAIT.as_secs()
                ))
            }
            MutationEvent::Output { .. } | MutationEvent::Ready(_) => {}
        }
    }
}

/// Steps 1 to 3: the maker started as `account`, its user namespace
/// mapped, both namespaces handed to `keep` (by the maker's pid, an
/// unreaped child of this process until the end), then the maker ended.
/// On any failure the maker is stopped (its drop) and nothing `keep` made
/// is undone here: the caller removes its holders.
pub fn make<T>(
    exec: &Exec,
    account: RunAs,
    keep: impl FnOnce(u32) -> Result<T, String>,
) -> Result<T, String> {
    let mut maker = exec
        .start_netns_maker(account)
        .map_err(|why| format!("the namespace maker: {why}"))?;
    let stdin = maker
        .take_stdin()
        .ok_or("the namespace maker has no stdin")?;
    match rustix::io::write(&stdin, b"\n") {
        Ok(1) => {}
        Ok(_) => return Err("the namespace maker: a short write".into()),
        // It ended already: its end says why.
        Err(rustix::io::Errno::PIPE) => {}
        Err(why) => return Err(format!("the namespace maker: {why}")),
    }
    echoed(&mut maker, Instant::now() + MAKER_WAIT)?;
    let pid = maker.pid();
    write_maps(pid, account)?;
    let kept = keep(pid)?;
    drop(stdin);
    ended(&mut maker, Instant::now() + MAKER_WAIT)?;
    Ok(kept)
}

#[cfg(test)]
#[path = "userns/tests.rs"]
mod tests;
