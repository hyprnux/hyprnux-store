//! The build account `Init` made, checked from root before the base is
//! stamped (`docs/privileged-helper.md` section 9.3): the base's
//! `etc/passwd` and `etc/group`, each opened with `O_NOFOLLOW` below an
//! `etc/` held to the owner and write-bit rule, a regular file of root with
//! no group or other write, plain text of at most [`DB_MAX_BYTES`], must
//! hold the build account's exact line once and no other entry of its id.
//! `systemd-sysusers` exits 0 even when it could not add an entry; this
//! check is what tells.

use std::ffi::OsStr;
use std::fs::File;
use std::io::Read;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::path::Path;

use hyprnux_policy::owned_and_not_writable;
use rustix::fs::{FileType, Mode, OFlags};

use crate::helper::aur::account::DB_MAX_BYTES;
use crate::helper::aur::stage::argv::{group_line, passwd_line, BUILD_ACCOUNT};
use crate::helper::aur::stage::BUILD_UID;
use crate::helper::root::{check_dir, open_dir_at};

/// The id's field in a `passwd` line and in a `group` line.
const ID_FIELD: usize = 2;

/// The base below `base` (at `here`, for the log) holds the build account
/// exactly; why not, otherwise.
pub(super) fn check(base: &OwnedFd, here: &Path, owner: u32) -> Result<(), String> {
    let here = here.join("etc");
    let etc = open_dir_at(base, OsStr::new("etc"), &here).map_err(|why| why.to_string())?;
    check_dir(&etc, &here, owner).map_err(|why| why.to_string())?;
    let passwd = read(etc.as_fd(), "passwd", owner)?;
    let group = read(etc.as_fd(), "group", owner)?;
    check_dbs(&passwd, &group)
}

/// `etc/passwd` and `etc/group` as read.
pub(super) fn check_dbs(passwd: &[u8], group: &[u8]) -> Result<(), String> {
    check_db("passwd", passwd, &passwd_line())?;
    check_db("group", group, &group_line())
}

fn read(etc: BorrowedFd<'_>, name: &str, owner: u32) -> Result<Vec<u8>, String> {
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
    let fd = rustix::fs::openat(etc, name, flags, Mode::empty())
        .map_err(|errno| format!("etc/{name}: {errno}"))?;
    let stat = rustix::fs::fstat(&fd).map_err(|errno| format!("etc/{name}: {errno}"))?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
        return Err(format!("etc/{name} is not a regular file"));
    }
    owned_and_not_writable(&stat, owner).map_err(|why| format!("etc/{name}: {why}"))?;
    let mut bytes = Vec::new();
    File::from(fd)
        .take(DB_MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|why| format!("etc/{name}: {why}"))?;
    if bytes.len() as u64 > DB_MAX_BYTES {
        return Err(format!("etc/{name} is over {DB_MAX_BYTES} bytes"));
    }
    Ok(bytes)
}

/// `bytes` is text with no NUL; exactly one line names the build account,
/// and it is `line`; no other line has the build id.
fn check_db(name: &str, bytes: &[u8], line: &str) -> Result<(), String> {
    let text = std::str::from_utf8(bytes).map_err(|_| format!("etc/{name} is not text"))?;
    if text.contains('\0') {
        return Err(format!("etc/{name} is not text"));
    }
    let id = BUILD_UID.to_string();
    let mut found = 0usize;
    for entry in text.split('\n') {
        if entry.split(':').next() == Some(BUILD_ACCOUNT) {
            if entry != line {
                return Err(format!("etc/{name}: {BUILD_ACCOUNT} is not as made"));
            }
            found += 1;
        } else if entry.split(':').nth(ID_FIELD) == Some(id.as_str()) {
            return Err(format!("etc/{name}: another entry has id {BUILD_UID}"));
        }
    }
    match found {
        1 => Ok(()),
        n => Err(format!("etc/{name}: {n} entries for {BUILD_ACCOUNT}")),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    use super::*;
    use crate::test_support::Scratch;

    const PASSWD: &str = "root:x:0:0::/root:/usr/bin/bash\n\
        aurbuild:x:1000:1000:Hyprnux AUR build:/build/home:/usr/bin/nologin\n";
    const GROUP: &str = "root:x:0:root\naurbuild:x:1000:\n";

    #[test]
    fn the_account_init_made_passes() {
        assert_eq!(check_dbs(PASSWD.as_bytes(), GROUP.as_bytes()), Ok(()));
    }

    #[test]
    fn a_missing_changed_doubled_or_shadowed_account_is_refused() {
        let missing_user = "root:x:0:0::/root:/usr/bin/bash\n";
        let missing_group = "root:x:0:root\n";
        let other_group = PASSWD.replace("1000:Hyprnux", "100:Hyprnux");
        let doubled = format!(
            "{PASSWD}aurbuild:x:1000:1000:Hyprnux AUR build:/build/home:/usr/bin/nologin\n"
        );
        let shadowed = format!("{PASSWD}other:x:1000:1000::/:/usr/bin/nologin\n");
        let shadowed_group = format!("{GROUP}users:x:1000:\n");
        let crlf = PASSWD.replace('\n', "\r\n");
        let with_nul = format!("{PASSWD}\0");
        for (passwd, group) in [
            (missing_user, GROUP),
            (PASSWD, missing_group),
            (other_group.as_str(), GROUP),
            (doubled.as_str(), GROUP),
            (shadowed.as_str(), GROUP),
            (PASSWD, shadowed_group.as_str()),
            (crlf.as_str(), GROUP),
            (with_nul.as_str(), GROUP),
            ("", ""),
        ] {
            assert!(
                check_dbs(passwd.as_bytes(), group.as_bytes()).is_err(),
                "{passwd:?} {group:?}"
            );
        }
        assert!(check_dbs(&[0xff, b'\n'], GROUP.as_bytes()).is_err());
    }

    /// The files themselves: read below `etc/` with nothing followed, a
    /// regular file of the owner with no group or other write.
    #[test]
    fn the_account_files_are_read_with_nothing_followed() {
        let owner = rustix::process::geteuid().as_raw();
        type Spoil = fn(&Path);
        let cases: [(&str, Spoil, bool); 5] = [
            ("as made", |_| {}, true),
            (
                "passwd a link",
                |etc| {
                    fs::rename(etc.join("passwd"), etc.join("real")).unwrap();
                    std::os::unix::fs::symlink("real", etc.join("passwd")).unwrap();
                },
                false,
            ),
            (
                "group writable by its group",
                |etc| {
                    fs::set_permissions(etc.join("group"), fs::Permissions::from_mode(0o664))
                        .unwrap();
                },
                false,
            ),
            (
                "group a folder",
                |etc| {
                    fs::remove_file(etc.join("group")).unwrap();
                    fs::create_dir(etc.join("group")).unwrap();
                },
                false,
            ),
            (
                "etc writable by others",
                |etc| {
                    fs::set_permissions(etc, fs::Permissions::from_mode(0o777)).unwrap();
                },
                false,
            ),
        ];
        for (case, spoil, passes) in cases {
            let scratch = Scratch::new("base-account");
            let etc = scratch.path().join("etc");
            fs::create_dir(&etc).unwrap();
            fs::set_permissions(&etc, fs::Permissions::from_mode(0o755)).unwrap();
            for (name, bytes) in [("passwd", PASSWD), ("group", GROUP)] {
                fs::write(etc.join(name), bytes).unwrap();
                fs::set_permissions(etc.join(name), fs::Permissions::from_mode(0o644)).unwrap();
            }
            spoil(&etc);
            let base = rustix::fs::open(
                scratch.path(),
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .unwrap();
            let got = check(&base, scratch.path(), owner);
            assert_eq!(got.is_ok(), passes, "{case}: {got:?}");
        }
    }

    /// The real `systemd-sysusers` on a base's `etc/`: the fragment `Init`
    /// writes adds exactly what [`check_dbs`] wants, again on a second
    /// run; the old one (a gid with no group) ends 0 and adds nothing,
    /// which the check refuses.
    #[test]
    #[cfg_attr(
        not(debug_assertions),
        ignore = "needs systemd-sysusers, which a package build may lack: run by the gate's \
                  host tools step"
    )]
    fn host_tools_sysusers_adds_exactly_the_account_init_checks() {
        use crate::helper::aur::stage::argv::sysusers_fragment;
        const OLD: &str =
            "u! aurbuild 1000:1000 \"Hyprnux AUR build\" /build/home /usr/bin/nologin\n";
        let applied = |fragment: &str| {
            let scratch = Scratch::new("base-sysusers");
            let etc = scratch.path().join("root/etc");
            fs::create_dir_all(&etc).unwrap();
            fs::write(etc.join("passwd"), "root:x:0:0::/root:/usr/bin/bash\n").unwrap();
            fs::write(etc.join("group"), "root:x:0:root\n").unwrap();
            let conf = scratch.path().join("aurbuild.conf");
            fs::write(&conf, fragment).unwrap();
            for _ in 0..2 {
                #[allow(clippy::disallowed_methods)] // a fixed test program, run directly
                let status = std::process::Command::new("/usr/bin/systemd-sysusers")
                    .arg(format!("--root={}", scratch.path().join("root").display()))
                    .arg(&conf)
                    .env_clear()
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status()
                    .unwrap();
                // It ends 0 whether or not it added the account.
                assert!(status.success(), "{status:?}");
            }
            check_dbs(
                &fs::read(etc.join("passwd")).unwrap(),
                &fs::read(etc.join("group")).unwrap(),
            )
        };
        assert_eq!(applied(&sysusers_fragment()), Ok(()));
        assert!(applied(OLD).is_err());
    }
}
