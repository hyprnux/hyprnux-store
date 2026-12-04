//! The stage's mounts (`docs/privileged-helper.md` section 9.3): a path
//! bound on itself, then remounted read-only, or writable with no exec,
//! setuid or device. Each remount is checked on the flags read back. The
//! stage program's [`Sys`](super::steps::Sys) calls these; a host test runs
//! them in a user namespace.

use rustix::fs::StatVfsMountFlags;
use rustix::mount::MountFlags;

use super::StageError;

/// The flags a remount keeps from the mount as it is: in a user namespace,
/// a remount must keep the ones a more privileged namespace locked.
const KEPT: [(StatVfsMountFlags, MountFlags); 6] = [
    (StatVfsMountFlags::NOSUID, MountFlags::NOSUID),
    (StatVfsMountFlags::NODEV, MountFlags::NODEV),
    (StatVfsMountFlags::NOEXEC, MountFlags::NOEXEC),
    (StatVfsMountFlags::NOATIME, MountFlags::NOATIME),
    (StatVfsMountFlags::NODIRATIME, MountFlags::NODIRATIME),
    (StatVfsMountFlags::RELATIME, MountFlags::RELATIME),
];

/// Bind-mounts `path` on itself: a mount of its own.
pub fn bind_self(path: &str) -> Result<(), StageError> {
    rustix::mount::mount_bind(path, path).map_err(|why| StageError::io(path, why.into()))
}

/// `MS_REMOUNT | MS_BIND | MS_RDONLY`, plus the kept flags.
pub fn remount_ro(path: &str) -> Result<(), StageError> {
    remount(path, MountFlags::RDONLY, "still writable", is_ro)
}

/// `MS_REMOUNT | MS_BIND | MS_NOSUID | MS_NODEV | MS_NOEXEC`, plus the
/// kept flags; the mount stays writable.
pub fn remount_noexec(path: &str) -> Result<(), StageError> {
    remount(
        path,
        NOEXEC,
        "exec, setuid or devices still allowed, or read-only",
        is_noexec,
    )
}

/// What [`remount_noexec`] adds.
pub const NOEXEC: MountFlags = MountFlags::NOSUID
    .union(MountFlags::NODEV)
    .union(MountFlags::NOEXEC);

/// The remount's flags: `MS_BIND`, `added`, and the kept ones `now` has.
pub fn flags(now: StatVfsMountFlags, added: MountFlags) -> MountFlags {
    KEPT.iter()
        .filter(|(vfs, _)| now.contains(*vfs))
        .fold(MountFlags::BIND | added, |flags, (_, mount)| flags | *mount)
}

/// Read back after [`remount_ro`].
pub fn is_ro(now: StatVfsMountFlags) -> bool {
    now.contains(StatVfsMountFlags::RDONLY)
}

/// Read back after [`remount_noexec`]: no exec, setuid or device, and
/// writable.
pub fn is_noexec(now: StatVfsMountFlags) -> bool {
    now.contains(StatVfsMountFlags::NOSUID | StatVfsMountFlags::NODEV | StatVfsMountFlags::NOEXEC)
        && !now.contains(StatVfsMountFlags::RDONLY)
}

/// [`flags`] on the mount at `path`, then `holds` on its flags as read
/// again; `Layout` (`path`, `not`) when it does not.
fn remount(
    path: &str,
    added: MountFlags,
    not: &str,
    holds: fn(StatVfsMountFlags) -> bool,
) -> Result<(), StageError> {
    let read = || {
        rustix::fs::statvfs(path)
            .map(|vfs| vfs.f_flag)
            .map_err(|why| StageError::io(path, why.into()))
    };
    rustix::mount::mount_remount(path, flags(read()?, added), "")
        .map_err(|why| StageError::io(path, why.into()))?;
    if holds(read()?) {
        Ok(())
    } else {
        Err(StageError::Layout(format!("{path} ({not})")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_remount_adds_its_flags_and_keeps_the_locked_ones() {
        let none = StatVfsMountFlags::empty();
        assert_eq!(flags(none, NOEXEC), MountFlags::BIND | NOEXEC);
        assert!(!flags(none, NOEXEC).contains(MountFlags::RDONLY));
        assert_eq!(
            flags(none, MountFlags::RDONLY),
            MountFlags::BIND | MountFlags::RDONLY
        );
        // nspawn's tmpfs: `nodev`, kept by a read-only remount.
        let nodev = StatVfsMountFlags::NODEV | StatVfsMountFlags::RELATIME;
        assert_eq!(
            flags(nodev, MountFlags::RDONLY),
            MountFlags::BIND | MountFlags::RDONLY | MountFlags::NODEV | MountFlags::RELATIME
        );
        // Read-only is never kept: only `remount_ro` adds it.
        assert_eq!(
            flags(StatVfsMountFlags::RDONLY, NOEXEC),
            MountFlags::BIND | NOEXEC
        );
    }

    #[test]
    fn a_remount_holds_only_with_all_its_flags_read_back() {
        let all = StatVfsMountFlags::NOSUID | StatVfsMountFlags::NODEV | StatVfsMountFlags::NOEXEC;
        assert!(is_noexec(all));
        assert!(!is_noexec(all | StatVfsMountFlags::RDONLY));
        for missing in [
            StatVfsMountFlags::NOSUID,
            StatVfsMountFlags::NODEV,
            StatVfsMountFlags::NOEXEC,
        ] {
            assert!(!is_noexec(all - missing));
        }
        assert!(is_ro(StatVfsMountFlags::RDONLY));
        assert!(!is_ro(all));
    }
}
