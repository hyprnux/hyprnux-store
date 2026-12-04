//! The root lane across processes (`docs/headless-install.md` §12): one
//! Store transaction that needs root at a time per user, the window's or a
//! headless run's. An exclusive, non-blocking `flock` on
//! `$XDG_RUNTIME_DIR/hyprnux-store/root-lane.lock`, held for the whole
//! root step and dropped with it (or with the process).
//!
//! - The folder is the store's private one (0700, ours, opened with
//!   `O_NOFOLLOW`): a link or a shared folder is refused, never followed.
//! - The lock file is created 0600 if missing, opened with `O_NOFOLLOW` and
//!   checked to be a regular file of ours. It holds nothing: only its lock
//!   counts, and nothing ever deletes it.

use std::io;
use std::os::fd::OwnedFd;

use rustix::fs::{FileType, FlockOperation, Mode, OFlags};
use rustix::io::Errno;

use crate::private_dir::{ensure_private_dir, RuntimeDir};

/// The store's folder in the runtime folder.
const FOLDER: &str = "hyprnux-store";
/// The lock file in it.
const LOCK: &str = "root-lane.lock";

/// The root lane, held until dropped.
#[derive(Debug)]
pub struct Held {
    /// Unlocked, then closed, when dropped.
    fd: OwnedFd,
}

impl Drop for Held {
    /// A copy of the descriptor that another thread's `fork` holds until
    /// its `exec` shares the lock: unlocking frees every copy, closing ours
    /// alone would not.
    fn drop(&mut self) {
        crate::flock::unlock(&self.fd);
    }
}

/// Takes the root lane at once: `None` when another holder has it, an error
/// when the folder or the file cannot be trusted.
pub fn try_take(runtime: &RuntimeDir) -> io::Result<Option<Held>> {
    let path = runtime.path().join(FOLDER);
    let folder =
        ensure_private_dir(runtime.fd(), FOLDER, runtime.uid(), &path).map_err(io::Error::other)?;
    let flags = OFlags::RDWR | OFlags::CREATE | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NOCTTY;
    let fd = rustix::fs::openat(&folder, LOCK, flags, Mode::from_raw_mode(0o600))?;
    let stat = rustix::fs::fstat(&fd)?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile
        || stat.st_uid != runtime.uid()
    {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    match rustix::fs::flock(&fd, FlockOperation::NonBlockingLockExclusive) {
        Ok(()) => Ok(Some(Held { fd })),
        Err(Errno::WOULDBLOCK) => Ok(None),
        Err(errno) => Err(errno.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::pacman_sandbox;

    /// A copy of the lane's descriptor, as a forked child holds it until its
    /// `exec`, shares the lock: dropping the lane still frees it. Fails
    /// while the drop only closes the descriptor.
    #[test]
    fn dropping_the_lane_frees_it_though_a_copy_of_its_descriptor_lives() {
        let sandbox = pacman_sandbox("root-lane-copy", &[], &[]);
        let runtime = sandbox.runtime();
        let held = try_take(&runtime).unwrap().expect("free");
        let copy = held.fd.try_clone().unwrap();
        assert!(try_take(&runtime).unwrap().is_none());
        drop(held);
        assert!(try_take(&runtime).unwrap().is_some());
        drop(copy);
    }
}
