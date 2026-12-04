//! A private FIFO a person writes one byte into, and the wait for it: the
//! window gate's (`planner/pacman_runner/gate.rs`, the `window-gate`
//! feature) and the debug simulation's holds (`runners/sim_script.rs`).
//! Built only where one of them is.
//!
//! - The folder is the store's private one in the runtime folder (0700,
//!   ours, not a link); the FIFO is created 0600 if missing, opened with
//!   `O_NOFOLLOW` and checked: a FIFO, ours, mode exactly 0600. Anything
//!   else is refused.
//! - The wait is one `poll` on the FIFO and the cancel descriptor (looked at
//!   first), with no timeout, and reads one byte. What the byte means is the
//!   caller's.

use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::path::Path;

use rustix::event::{poll, PollFd, PollFlags};
use rustix::fs::{FileType, Mode, OFlags};
use rustix::io::Errno;

use crate::private_dir::{ensure_private_dir, RuntimeDir};

/// The store's folder in the runtime folder.
pub const FOLDER: &str = "hyprnux-store";

/// The FIFO `name` in the store's folder of `runtime`, created 0600 if
/// missing, opened without following a link and checked.
pub fn open(runtime: &RuntimeDir, name: &str) -> Result<OwnedFd, String> {
    let path = runtime.path().join(FOLDER);
    let folder = ensure_private_dir(runtime.fd(), FOLDER, runtime.uid(), &path)
        .map_err(|why| why.to_string())?;
    open_in(&folder, name, &path.join(name), runtime.uid())
}

/// The FIFO `name` in `folder` (shown as `path`), created 0600 if missing,
/// opened with `O_NOFOLLOW` and checked against `uid`.
pub fn open_in(folder: &OwnedFd, name: &str, path: &Path, uid: u32) -> Result<OwnedFd, String> {
    let shown = path.display();
    match rustix::fs::mknodat(folder, name, FileType::Fifo, Mode::from_raw_mode(0o600), 0) {
        Ok(()) | Err(Errno::EXIST) => {}
        Err(errno) => return Err(format!("cannot create {shown}: {errno}")),
    }
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let fifo =
        rustix::fs::openat(folder, name, flags, Mode::empty()).map_err(|errno| match errno {
            Errno::LOOP => format!("{shown} is a symbolic link"),
            other => format!("cannot open {shown}: {other}"),
        })?;
    let stat =
        rustix::fs::fstat(&fifo).map_err(|errno| format!("cannot inspect {shown}: {errno}"))?;
    check(
        FileType::from_raw_mode(stat.st_mode),
        stat.st_uid,
        stat.st_mode,
        uid,
    )
    .map_err(|why| format!("{shown} {why}"))?;
    Ok(fifo)
}

/// A FIFO of `uid`'s, mode exactly 0600.
pub fn check(kind: FileType, owner: u32, mode: u32, uid: u32) -> Result<(), &'static str> {
    if kind != FileType::Fifo {
        return Err("is not a FIFO");
    }
    if owner != uid {
        return Err("is not ours");
    }
    if mode & 0o7777 != 0o600 {
        return Err("is not mode 0600");
    }
    Ok(())
}

/// What woke a [`wait_byte`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Woken {
    /// A writer wrote this byte (the first one).
    Byte(u8),
    /// The writer closed without a byte.
    Closed,
    /// The cancel descriptor woke the wait.
    Cancelled,
    /// `poll` failed.
    PollFailed(Errno),
    /// The read failed.
    ReadFailed(Errno),
}

/// Waits on `fifo` and `cancel` (looked at first) with no timeout, and reads
/// one byte.
pub fn wait_byte(fifo: &OwnedFd, cancel: Option<BorrowedFd<'_>>) -> Woken {
    loop {
        let mut fds = Vec::with_capacity(2);
        if let Some(cancel) = &cancel {
            fds.push(PollFd::new(cancel, PollFlags::IN));
        }
        fds.push(PollFd::new(fifo, PollFlags::IN));
        match poll(&mut fds, None) {
            Ok(_) => {}
            Err(Errno::INTR) => continue,
            Err(errno) => return Woken::PollFailed(errno),
        }
        if cancel.is_some() && !fds[0].revents().is_empty() {
            return Woken::Cancelled;
        }
        let mut byte = [0u8; 1];
        match rustix::io::read(fifo.as_fd(), &mut byte) {
            Ok(1) => return Woken::Byte(byte[0]),
            Ok(_) => return Woken::Closed,
            Err(Errno::AGAIN | Errno::INTR) => {}
            Err(errno) => return Woken::ReadFailed(errno),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;
    use crate::test_support::Scratch;

    const NAME: &str = "fifo";

    fn folder(scratch: &Scratch) -> OwnedFd {
        rustix::fs::open(
            scratch.path(),
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .unwrap()
    }

    fn uid() -> u32 {
        rustix::process::geteuid().as_raw()
    }

    /// A FIFO that is not the person's own is refused, even 0600: someone
    /// else could write the byte. Fails without the owner check.
    #[test]
    fn foreign_fifo_refused() {
        let scratch = Scratch::new("fifo-foreign");
        let path = scratch.path().join(NAME);
        open_in(&folder(&scratch), NAME, &path, uid()).unwrap();
        let got = open_in(&folder(&scratch), NAME, &path, uid() + 1);
        assert!(
            matches!(&got, Err(why) if why.contains("is not ours")),
            "{got:?}"
        );
        // Another mode, ours: refused too.
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o620)).unwrap();
        let got = open_in(&folder(&scratch), NAME, &path, uid());
        assert!(matches!(&got, Err(why) if why.contains("0600")), "{got:?}");
    }

    #[test]
    fn a_created_fifo_is_0600_and_a_byte_wakes_the_wait() {
        let scratch = Scratch::new("fifo-byte");
        let path = scratch.path().join(NAME);
        let fifo = open_in(&folder(&scratch), NAME, &path, uid()).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o7777, 0o600);
        let writer = rustix::fs::open(
            &path,
            OFlags::WRONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .unwrap();
        rustix::io::write(&writer, b"n").unwrap();
        assert_eq!(wait_byte(&fifo, None), Woken::Byte(b'n'));
        drop(writer);
        assert_eq!(wait_byte(&fifo, None), Woken::Closed);
    }
}
