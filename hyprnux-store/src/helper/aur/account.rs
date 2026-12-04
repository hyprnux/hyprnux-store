//! The two host accounts of AUR building (`docs/privileged-helper.md` 9.3,
//! "The accounts"), which the `hyprnux-store-aurbuild` package's sysusers
//! file makes:
//!
//! - [`ACCOUNT`], `hyprnux-aurbuild`: the checker runs as it;
//! - [`NET_ACCOUNT`], `hyprnux-aurnet`: pasta alone runs as it, and owns
//!   the user namespace of each build namespace (9.5). No step, the checker
//!   included, ever runs as it.
//!
//! Root checks the first with [`check`], the one rule of both its readers:
//! B2 of each build, before anything runs as it, and each install; and the
//! second with [`check_net`], at B2, under the same rule. It reads
//! `/etc/passwd` and `/etc/group` by descriptor, strictly and bounded, and
//! refuses (`unsafe_install`, `build_account`) unless the account is there
//! once, with a system uid no other account has, a gid equal to it, its
//! own primary group with no member, [`NOLOGIN`], and no supplementary
//! group. systemd gives a `User=` unit its account's supplementary groups:
//! one (`docker`, `wheel`) would hand them to the process that reads the
//! untrusted output; pasta keeps none, but its account is held to the same
//! rule.
//!
//! A database that does not read as one (a line with the wrong number of
//! fields, a number that is not one) refuses too: root does not guess what
//! an account it cannot read is allowed to do.

use std::fs::File;
use std::io::Read;
use std::path::Path;

use hyprnux_policy::owned_and_not_writable;
use rustix::fs::{FileType, Mode, OFlags};

use crate::helper::root::HelperRoot;

/// The checker's account, and its primary group's: the sysusers
/// fragment's, the checker unit's `User=` and `Group=`.
pub const ACCOUNT: &str = "hyprnux-aurbuild";

/// pasta's account, and its primary group's: the sysusers fragment's,
/// pasta's `--runas`, and the owner of each build namespace's user
/// namespace.
pub const NET_ACCOUNT: &str = "hyprnux-aurnet";

/// The most bytes root reads of either database.
pub const DB_MAX_BYTES: u64 = 1 << 20;

/// The highest system uid and gid (`login.defs`' `SYS_UID_MAX`, as Arch
/// ships it).
pub const SYSTEM_ID_MAX: u32 = 999;

/// The one shell the account may have: the path the sysusers fragment
/// writes. `/usr/sbin/nologin` is the same program on Arch (`/usr/sbin`
/// links to `/usr/bin`), but sysusers never writes it there: another
/// spelling means a hand edited the account, and root does not guess.
pub const NOLOGIN: &str = "/usr/bin/nologin";

const ETC: &str = "/etc";

/// How a database is opened: read only, never through a link, never
/// blocking, never inherited.
const DB_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::NOFOLLOW)
    .union(OFlags::NONBLOCK)
    .union(OFlags::NOCTTY)
    .union(OFlags::CLOEXEC);

/// The account, as the databases say it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BuildAccount {
    pub uid: u32,
    pub gid: u32,
}

/// Why an account cannot be used. Shown on the helper's stderr only, after
/// the account's name: the app gets `unsafe_install`, `build_account`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AccountRefused {
    #[error("/etc/{0} cannot be read safely: {1}")]
    Unreadable(&'static str, String),
    #[error("/etc/{0} line {1} is not one of its lines")]
    Malformed(&'static str, usize),
    #[error("no such account")]
    Missing,
    #[error("named twice in /etc/{0}")]
    Twice(&'static str),
    #[error("its uid {0} is not a system uid")]
    NotSystem(u32),
    #[error("another account has its uid {0}")]
    SharedUid(u32),
    #[error("its primary group is not its own")]
    Group,
    #[error("its gid {1} is not its uid {0}")]
    GidNotUid(u32, u32),
    #[error("its group has a member")]
    Members,
    #[error("its shell is not nologin")]
    Shell,
    #[error("a member of another group")]
    Supplementary,
}

/// Reads both databases under `root` and checks [`ACCOUNT`].
pub fn check(root: &HelperRoot) -> Result<BuildAccount, AccountRefused> {
    check_named(root, ACCOUNT)
}

/// Reads both databases under `root` and checks [`NET_ACCOUNT`].
pub fn check_net(root: &HelperRoot) -> Result<BuildAccount, AccountRefused> {
    check_named(root, NET_ACCOUNT)
}

fn check_named(root: &HelperRoot, name: &str) -> Result<BuildAccount, AccountRefused> {
    let etc = root
        .open_dir(Path::new(ETC))
        .map_err(|why| AccountRefused::Unreadable("passwd", format!("{why:?}")))?;
    let passwd = read_db(&etc, "passwd", root.owner())?;
    let group = read_db(&etc, "group", root.owner())?;
    check_dbs_of(name, &passwd, &group)
}

/// One database: a regular file of `owner` nobody else can write, at most
/// [`DB_MAX_BYTES`] (one byte past it, from a file that grew since its
/// `fstat`, refuses as well).
fn read_db(
    etc: &std::os::fd::OwnedFd,
    name: &'static str,
    owner: u32,
) -> Result<Vec<u8>, AccountRefused> {
    let unreadable = |why: String| AccountRefused::Unreadable(name, why);
    let fd = rustix::fs::openat(etc, name, DB_FLAGS, Mode::empty())
        .map_err(|errno| unreadable(errno.to_string()))?;
    let stat = rustix::fs::fstat(&fd).map_err(|errno| unreadable(errno.to_string()))?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
        return Err(unreadable("not a regular file".into()));
    }
    owned_and_not_writable(&stat, owner).map_err(|why| unreadable(format!("{why:?}")))?;
    if stat.st_size < 0 || stat.st_size as u64 > DB_MAX_BYTES {
        return Err(unreadable("too large".into()));
    }
    let mut bytes = Vec::new();
    File::from(fd)
        .take(DB_MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|why| unreadable(why.to_string()))?;
    if bytes.len() as u64 > DB_MAX_BYTES {
        return Err(unreadable("too large".into()));
    }
    Ok(bytes)
}

/// Every line of a database, split on `:` into exactly `fields` fields;
/// the one empty line a final newline leaves is not a line.
fn lines<'a>(
    bytes: &'a [u8],
    name: &'static str,
    fields: usize,
) -> Result<Vec<Vec<&'a [u8]>>, AccountRefused> {
    let body = bytes.strip_suffix(b"\n").unwrap_or(bytes);
    if body.is_empty() {
        return Ok(Vec::new());
    }
    body.split(|&b| b == b'\n')
        .enumerate()
        .map(|(index, line)| {
            let parts: Vec<&[u8]> = line.split(|&b| b == b':').collect();
            if parts.len() == fields {
                Ok(parts)
            } else {
                Err(AccountRefused::Malformed(name, index + 1))
            }
        })
        .collect()
}

/// A uid or gid: ASCII digits only, no sign, no leading zero, a `u32`.
fn id(field: &[u8], name: &'static str, line: usize) -> Result<u32, AccountRefused> {
    let malformed = AccountRefused::Malformed(name, line);
    let good = !field.is_empty()
        && field.iter().all(u8::is_ascii_digit)
        && (field == b"0" || field[0] != b'0');
    if !good {
        return Err(malformed);
    }
    std::str::from_utf8(field)
        .ok()
        .and_then(|text| text.parse().ok())
        .ok_or(malformed)
}

/// The rule of this module on the two databases' bytes, for [`ACCOUNT`].
pub fn check_dbs(passwd: &[u8], group: &[u8]) -> Result<BuildAccount, AccountRefused> {
    check_dbs_of(ACCOUNT, passwd, group)
}

/// The rule of this module on the two databases' bytes, for `account`.
pub fn check_dbs_of(
    account: &str,
    passwd: &[u8],
    group: &[u8],
) -> Result<BuildAccount, AccountRefused> {
    let users = lines(passwd, "passwd", 7)?;
    let groups = lines(group, "group", 4)?;
    let name = account.as_bytes();

    let mut uids = Vec::with_capacity(users.len());
    for (index, user) in users.iter().enumerate() {
        uids.push(id(user[2], "passwd", index + 1)?);
        id(user[3], "passwd", index + 1)?;
    }
    let mut found = users.iter().enumerate().filter(|(_, user)| user[0] == name);
    let (at, user) = found.next().ok_or(AccountRefused::Missing)?;
    if found.next().is_some() {
        return Err(AccountRefused::Twice("passwd"));
    }
    let uid = uids[at];
    let gid = id(user[3], "passwd", at + 1)?;
    if uid == 0 || uid > SYSTEM_ID_MAX {
        return Err(AccountRefused::NotSystem(uid));
    }
    if uids.iter().filter(|&&other| other == uid).count() != 1 {
        return Err(AccountRefused::SharedUid(uid));
    }
    if user[6] != NOLOGIN.as_bytes() {
        return Err(AccountRefused::Shell);
    }

    let mut own = None;
    for (index, entry) in groups.iter().enumerate() {
        let this = id(entry[2], "group", index + 1)?;
        if entry[0] == name {
            if own.is_some() {
                return Err(AccountRefused::Twice("group"));
            }
            own = Some(this);
        } else if this == gid {
            // Another group with the same gid: the primary group is not
            // the account's own.
            return Err(AccountRefused::Group);
        }
        let members = entry[3];
        if !members.is_empty() && members.split(|&b| b == b',').any(|member| member == name) {
            return Err(AccountRefused::Supplementary);
        }
        if entry[0] == name && !members.is_empty() {
            return Err(AccountRefused::Members);
        }
    }
    if own != Some(gid) || gid == 0 || gid > SYSTEM_ID_MAX {
        return Err(AccountRefused::Group);
    }
    // sysusers gives the account the same number for both; another one
    // means a hand made it.
    if gid != uid {
        return Err(AccountRefused::GidNotUid(uid, gid));
    }
    Ok(BuildAccount { uid, gid })
}

#[cfg(test)]
mod tests;
