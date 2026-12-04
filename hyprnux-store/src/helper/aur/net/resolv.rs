//! The resolvers of a fetch or a ticked build (`docs/privileged-helper.md`
//! section 9.5): `/run/hyprnux-store/<id>/resolv.conf`, root 0644, bound
//! read-only on `/etc/resolv.conf`. Fixed public resolvers, the ones the
//! table lets port 53 reach; the host's resolver is out of reach.
//!
//! Root writes it ([`write`]) as it makes the fetch or an opt-in
//! namespace; the bind takes its path from the [`ResolvConf`] only that
//! write gives, so no container argv names it before it is there.

use std::fs::File;
use std::io::{Read, Write};
use std::net::IpAddr;
use std::os::fd::BorrowedFd;

use rustix::fs::{AtFlags, FileType, Mode, OFlags};
use rustix::io::Errno;

use super::table::{DNS4, DNS6};

/// The file's whole text.
pub const RESOLV_CONF: &str = "\
# Hyprnux Store community builds: fixed public resolvers (Quad9).
nameserver 9.9.9.9
nameserver 149.112.112.112
nameserver 2620:fe::fe
nameserver 2620:fe::9
options edns0 trust-ad
";

/// The file's name in the build's run folder.
pub const RESOLV_NAME: &str = "resolv.conf";
/// Its mode.
const RESOLV_MODE: u32 = 0o644;

/// The file root wrote: the path a container binds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvConf {
    path: String,
}

impl ResolvConf {
    /// Once [`write`] passed for the run folder at `path`'s parent.
    pub(in crate::helper::aur) fn written(path: String) -> Self {
        Self { path }
    }

    pub fn path(&self) -> &str {
        &self.path
    }
}

#[cfg(test)]
impl ResolvConf {
    /// `id`'s run folder's file, nothing written: for the tests of what
    /// takes the proof.
    pub(in crate::helper::aur) fn of(id: &crate::helper::aur::build::step::BuildId) -> Self {
        Self::written(crate::helper::aur::build::paths::resolv_conf(id))
    }
}

/// [`RESOLV_CONF`] as [`RESOLV_NAME`] in the run folder `run`: a new file
/// (`O_CREAT | O_EXCL | O_NOFOLLOW | O_CLOEXEC`), exactly 0644, synced; a
/// failed write removes it. One already there (the fetch's, for a ticked
/// build) is kept only when it is a regular 0644 file of the run folder's
/// owner holding exactly that text; anything else refuses, and it is never
/// written again.
pub fn write(run: BorrowedFd<'_>) -> Result<(), String> {
    let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let fd = match rustix::fs::openat(run, RESOLV_NAME, flags, Mode::from_raw_mode(RESOLV_MODE)) {
        Ok(fd) => fd,
        Err(Errno::EXIST) => return kept(run),
        Err(errno) => return Err(format!("{RESOLV_NAME}: {errno}")),
    };
    let written = (|| -> std::io::Result<()> {
        rustix::fs::fchmod(&fd, Mode::from_raw_mode(RESOLV_MODE))?;
        let mut file = File::from(fd);
        file.write_all(RESOLV_CONF.as_bytes())?;
        file.sync_all()
    })();
    written.map_err(|why| {
        let _ = rustix::fs::unlinkat(run, RESOLV_NAME, AtFlags::empty());
        format!("{RESOLV_NAME}: {why}")
    })
}

/// The file already there, held to what [`write`] makes.
fn kept(run: BorrowedFd<'_>) -> Result<(), String> {
    let refused = |why: &dyn std::fmt::Display| format!("{RESOLV_NAME} already there: {why}");
    let owner = rustix::fs::fstat(run)
        .map_err(|errno| refused(&errno))?
        .st_uid;
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let fd = rustix::fs::openat(run, RESOLV_NAME, flags, Mode::empty())
        .map_err(|errno| refused(&errno))?;
    let stat = rustix::fs::fstat(&fd).map_err(|errno| refused(&errno))?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile
        || stat.st_uid != owner
        || stat.st_mode & 0o7777 != RESOLV_MODE
    {
        return Err(refused(&"not root's regular 0644 file"));
    }
    let mut bytes = Vec::new();
    File::from(fd)
        .take(RESOLV_CONF.len() as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|why| refused(&why))?;
    if bytes != RESOLV_CONF.as_bytes() {
        return Err(refused(&"another text"));
    }
    Ok(())
}

/// The resolvers, in the file's order: what `build_plan` lists.
pub fn resolvers() -> Vec<IpAddr> {
    DNS4.iter()
        .map(|&v4| IpAddr::V4(v4))
        .chain(DNS6.iter().map(|&v6| IpAddr::V6(v6)))
        .collect()
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::fd::AsFd;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::path::Path;

    use super::*;
    use crate::test_support::Scratch;

    fn run_dir(scratch: &Scratch) -> std::os::fd::OwnedFd {
        rustix::fs::open(
            scratch.path(),
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .unwrap()
    }

    /// Written new, exactly 0644, the text whole; written again it is
    /// kept as it is.
    #[test]
    fn the_file_is_written_once_and_kept_only_when_it_is_the_same() {
        let scratch = Scratch::new("resolv-write");
        let run = run_dir(&scratch);
        let at = scratch.path().join(RESOLV_NAME);
        write(run.as_fd()).unwrap();
        let meta = fs::symlink_metadata(&at).unwrap();
        assert!(meta.file_type().is_file());
        assert_eq!(meta.mode() & 0o7777, 0o644);
        assert_eq!(meta.uid(), fs::metadata(scratch.path()).unwrap().uid());
        assert_eq!(fs::read(&at).unwrap(), RESOLV_CONF.as_bytes());
        let inode = meta.ino();
        write(run.as_fd()).unwrap();
        assert_eq!(fs::symlink_metadata(&at).unwrap().ino(), inode);
    }

    /// One already there that is not the same is refused, never written.
    #[test]
    fn a_file_already_there_that_is_not_the_same_is_refused_untouched() {
        type Spoil = fn(&Path);
        let cases: [(&str, Spoil); 6] = [
            ("another text", |at| {
                fs::write(at, "nameserver 10.0.0.1\n").unwrap()
            }),
            ("the text and more", |at| {
                fs::write(at, format!("{RESOLV_CONF}nameserver 10.0.0.1\n")).unwrap()
            }),
            ("a link to the same text", |at| {
                let real = at.with_file_name("real");
                fs::write(&real, RESOLV_CONF).unwrap();
                fs::set_permissions(&real, fs::Permissions::from_mode(0o644)).unwrap();
                std::os::unix::fs::symlink(&real, at).unwrap();
            }),
            ("writable by others", |at| {
                fs::write(at, RESOLV_CONF).unwrap();
                fs::set_permissions(at, fs::Permissions::from_mode(0o666)).unwrap();
            }),
            ("a folder", |at| fs::create_dir(at).unwrap()),
            ("a fifo", |at| {
                rustix::fs::mknodat(
                    rustix::fs::CWD,
                    at,
                    FileType::Fifo,
                    Mode::from_raw_mode(0o644),
                    0,
                )
                .unwrap()
            }),
        ];
        for (case, spoil) in cases {
            let scratch = Scratch::new("resolv-refused");
            let run = run_dir(&scratch);
            let at = scratch.path().join(RESOLV_NAME);
            spoil(&at);
            let before = fs::symlink_metadata(&at).unwrap();
            let got = write(run.as_fd());
            assert!(got.is_err(), "{case}: {got:?}");
            let after = fs::symlink_metadata(&at).unwrap();
            assert_eq!(
                (after.ino(), after.mode(), after.size()),
                (before.ino(), before.mode(), before.size()),
                "{case}"
            );
        }
    }

    /// The file names the table's resolvers and nothing else.
    #[test]
    fn the_file_names_the_tables_resolvers_only() {
        let named: Vec<IpAddr> = RESOLV_CONF
            .lines()
            .filter_map(|line| line.strip_prefix("nameserver "))
            .map(|addr| addr.parse().unwrap())
            .collect();
        assert_eq!(named, resolvers());
        let others: Vec<&str> = RESOLV_CONF
            .lines()
            .filter(|line| !line.starts_with('#') && !line.starts_with("nameserver "))
            .collect();
        assert_eq!(others, ["options edns0 trust-ad"]);
        assert_eq!(
            resolvers()
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>(),
            ["9.9.9.9", "149.112.112.112", "2620:fe::fe", "2620:fe::9"]
        );
    }
}
