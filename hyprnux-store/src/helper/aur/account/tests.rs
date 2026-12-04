use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};

use super::*;
use crate::test_support::Scratch;

const PASSWD: &str = "root:x:0:0::/root:/usr/bin/bash\n\
    alice:x:1000:1000::/home/alice:/usr/bin/zsh\n\
    hyprnux-aurbuild:x:961:961:Hyprnux Store community builds:/var/empty:/usr/bin/nologin\n";
const GROUP: &str = "root:x:0:root\nwheel:x:998:alice\nalice:x:1000:\nhyprnux-aurbuild:x:961:\n";

fn ok(passwd: &str, group: &str) -> Result<BuildAccount, AccountRefused> {
    check_dbs(passwd.as_bytes(), group.as_bytes())
}

#[test]
fn the_account_sysusers_makes_is_accepted() {
    assert_eq!(ok(PASSWD, GROUP), Ok(BuildAccount { uid: 961, gid: 961 }));
    // No final newline.
    assert!(ok(PASSWD.trim_end(), GROUP.trim_end()).is_ok());
}

#[test]
fn a_missing_or_doubled_account_refuses() {
    let without = PASSWD.replace("hyprnux-aurbuild:", "someone-else:");
    assert_eq!(ok(&without, GROUP), Err(AccountRefused::Missing));
    assert_eq!(ok("", GROUP), Err(AccountRefused::Missing));
    let twice = format!("{PASSWD}hyprnux-aurbuild:x:962:961::/var/empty:/usr/bin/nologin\n");
    assert_eq!(ok(&twice, GROUP), Err(AccountRefused::Twice("passwd")));
    let group_twice = format!("{GROUP}hyprnux-aurbuild:x:961:\n");
    assert_eq!(
        ok(PASSWD, &group_twice),
        Err(AccountRefused::Twice("group"))
    );
}

#[test]
fn a_uid_that_is_not_a_system_one_or_is_shared_refuses() {
    for (uid, want) in [
        ("0", AccountRefused::NotSystem(0)),
        ("1000", AccountRefused::NotSystem(1000)),
        ("65534", AccountRefused::NotSystem(65534)),
    ] {
        let passwd = PASSWD.replace(":961:961:", &format!(":{uid}:961:"));
        let got = ok(&passwd, GROUP);
        // uid 1000 is also alice's: either reason refuses.
        assert!(
            got == Err(want.clone()) || got == Err(AccountRefused::SharedUid(1000)),
            "{uid}: {got:?}"
        );
    }
    let shared = format!("{PASSWD}alias:x:961:100::/:/usr/bin/bash\n");
    assert_eq!(ok(&shared, GROUP), Err(AccountRefused::SharedUid(961)));
}

#[test]
fn a_primary_group_that_is_not_its_own_refuses() {
    // The passwd gid is wheel's.
    let passwd = PASSWD.replace(":961:961:", ":961:998:");
    assert_eq!(ok(&passwd, GROUP), Err(AccountRefused::Group));
    // No group of its name.
    let group = GROUP.replace("hyprnux-aurbuild:x:961:\n", "");
    assert_eq!(ok(PASSWD, &group), Err(AccountRefused::Group));
    // Its group has another gid.
    let group = GROUP.replace("hyprnux-aurbuild:x:961:", "hyprnux-aurbuild:x:962:");
    assert_eq!(ok(PASSWD, &group), Err(AccountRefused::Group));
    // Another group shares its gid.
    let group = format!("{GROUP}other:x:961:\n");
    assert_eq!(ok(PASSWD, &group), Err(AccountRefused::Group));
    // Group 0.
    let passwd = PASSWD.replace(":961:961:", ":961:0:");
    let group = GROUP
        .replace("root:x:0:root\n", "")
        .replace("hyprnux-aurbuild:x:961:", "hyprnux-aurbuild:x:0:");
    assert_eq!(ok(&passwd, &group), Err(AccountRefused::Group));
    // A group of its own, but not the number sysusers gives it.
    let passwd = PASSWD.replace(":961:961:", ":961:962:");
    let group = GROUP.replace("hyprnux-aurbuild:x:961:", "hyprnux-aurbuild:x:962:");
    assert_eq!(
        ok(&passwd, &group),
        Err(AccountRefused::GidNotUid(961, 962))
    );
    // Its group has a member: that member reaches what the group owns.
    let group = GROUP.replace("hyprnux-aurbuild:x:961:", "hyprnux-aurbuild:x:961:alice");
    assert_eq!(ok(PASSWD, &group), Err(AccountRefused::Members));
}

#[test]
fn a_shell_or_a_supplementary_group_refuses() {
    // `/usr/sbin/nologin` too: the same program on Arch, never what
    // sysusers writes (the build's B2 refused it, the install took it).
    for shell in [
        "/usr/bin/bash",
        "/bin/false",
        "",
        "/usr/bin/nologin2",
        "/usr/sbin/nologin",
        "/sbin/nologin",
        "/bin/nologin",
    ] {
        let passwd = PASSWD.replace(":/usr/bin/nologin", &format!(":{shell}"));
        assert_eq!(ok(&passwd, GROUP), Err(AccountRefused::Shell), "{shell}");
    }
    for group in [
        // systemd hands a `User=` unit its account's groups: `docker` is
        // root to whoever has it (the build's B2 let it through).
        format!("{GROUP}docker:x:970:hyprnux-aurbuild\n"),
        format!("{GROUP}docker:x:970:alice,hyprnux-aurbuild\n"),
        GROUP.replace("wheel:x:998:alice", "wheel:x:998:alice,hyprnux-aurbuild"),
        GROUP.replace("wheel:x:998:alice", "wheel:x:998:hyprnux-aurbuild"),
        GROUP.replace(
            "hyprnux-aurbuild:x:961:",
            "hyprnux-aurbuild:x:961:hyprnux-aurbuild",
        ),
    ] {
        assert_eq!(
            ok(PASSWD, &group),
            Err(AccountRefused::Supplementary),
            "{group}"
        );
    }
    // A member whose name only starts with it is someone else.
    let group = GROUP.replace("wheel:x:998:alice", "wheel:x:998:hyprnux-aurbuild2");
    assert!(ok(PASSWD, &group).is_ok());
}

#[test]
fn a_database_that_does_not_read_refuses() {
    for passwd in [
        format!("{PASSWD}broken line\n"),
        format!("{PASSWD}a:x:1:2:3:4\n"),
        format!("{PASSWD}a:x:1:2:3:4:5:6\n"),
        format!("{PASSWD}a:x:-1:2::/:/bin/sh\n"),
        format!("{PASSWD}a:x:+1:2::/:/bin/sh\n"),
        format!("{PASSWD}a:x:01:2::/:/bin/sh\n"),
        format!("{PASSWD}a:x:99999999999:2::/:/bin/sh\n"),
        format!("{PASSWD}\n"),
        format!("\n{PASSWD}"),
    ] {
        assert!(
            matches!(
                ok(&passwd, GROUP),
                Err(AccountRefused::Malformed("passwd", _))
            ),
            "{passwd:?}"
        );
    }
    for group in [format!("{GROUP}a:x:1\n"), format!("{GROUP}a:x:x:\n")] {
        assert!(
            matches!(
                ok(PASSWD, &group),
                Err(AccountRefused::Malformed("group", _))
            ),
            "{group:?}"
        );
    }
}

/// A sandbox `/etc` with both databases, as root writes them.
fn sandbox(label: &str) -> (Scratch, HelperRoot) {
    let scratch = Scratch::new(label);
    let etc = scratch.path().join("etc");
    fs::create_dir(&etc).unwrap();
    fs::write(etc.join("passwd"), PASSWD).unwrap();
    fs::write(etc.join("group"), GROUP).unwrap();
    for path in [scratch.path().to_path_buf(), etc.clone()] {
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    for name in ["passwd", "group"] {
        fs::set_permissions(etc.join(name), fs::Permissions::from_mode(0o644)).unwrap();
    }
    let root = HelperRoot::sandbox(scratch.path(), rustix::process::geteuid().as_raw()).unwrap();
    (scratch, root)
}

#[test]
fn the_databases_are_read_by_descriptor_and_held_to_their_rules() {
    let (scratch, root) = sandbox("account-ok");
    assert_eq!(check(&root), Ok(BuildAccount { uid: 961, gid: 961 }));

    // Not the owner's.
    let euid = rustix::process::geteuid().as_raw();
    let other = HelperRoot::sandbox(scratch.path(), euid + 1).unwrap();
    assert!(matches!(
        check(&other),
        Err(AccountRefused::Unreadable("passwd", _))
    ));

    let etc = scratch.path().join("etc");
    // Writable by the group.
    fs::set_permissions(etc.join("group"), fs::Permissions::from_mode(0o664)).unwrap();
    assert!(matches!(
        check(&root),
        Err(AccountRefused::Unreadable("group", _))
    ));
    fs::set_permissions(etc.join("group"), fs::Permissions::from_mode(0o644)).unwrap();

    // A link in its place.
    fs::rename(etc.join("passwd"), etc.join("passwd.real")).unwrap();
    symlink("passwd.real", etc.join("passwd")).unwrap();
    assert!(matches!(
        check(&root),
        Err(AccountRefused::Unreadable("passwd", _))
    ));
    fs::remove_file(etc.join("passwd")).unwrap();

    // Missing.
    assert!(matches!(
        check(&root),
        Err(AccountRefused::Unreadable("passwd", _))
    ));

    // Too large.
    let mut big = PASSWD.to_string();
    while big.len() as u64 <= DB_MAX_BYTES {
        big.push_str("filler:x:2000:2000::/:/usr/bin/nologin\n");
    }
    fs::write(etc.join("passwd"), big).unwrap();
    fs::set_permissions(etc.join("passwd"), fs::Permissions::from_mode(0o644)).unwrap();
    assert!(matches!(
        check(&root),
        Err(AccountRefused::Unreadable("passwd", _))
    ));
}

/// pasta's account is held to the same rule as the checker's,
/// by its own name: the checker's account does not stand in for it.
#[test]
fn the_network_account_is_checked_by_its_own_name() {
    let passwd = format!(
        "{PASSWD}hyprnux-aurnet:x:960:960:Hyprnux Store community builds network:/var/empty:/usr/bin/nologin\n"
    );
    let group = format!("{GROUP}hyprnux-aurnet:x:960:\n");
    assert_eq!(
        check_dbs_of(NET_ACCOUNT, passwd.as_bytes(), group.as_bytes()),
        Ok(BuildAccount { uid: 960, gid: 960 })
    );
    assert_eq!(
        check_dbs_of(NET_ACCOUNT, PASSWD.as_bytes(), GROUP.as_bytes()),
        Err(AccountRefused::Missing)
    );
    let shell = passwd.replace(
        "network:/var/empty:/usr/bin/nologin",
        "network:/var/empty:/usr/bin/bash",
    );
    assert_eq!(
        check_dbs_of(NET_ACCOUNT, shell.as_bytes(), group.as_bytes()),
        Err(AccountRefused::Shell)
    );
    let member = format!("{group}wheel2:x:997:hyprnux-aurnet\n");
    assert_eq!(
        check_dbs_of(NET_ACCOUNT, passwd.as_bytes(), member.as_bytes()),
        Err(AccountRefused::Supplementary)
    );
    assert_ne!(NET_ACCOUNT, ACCOUNT);
}
