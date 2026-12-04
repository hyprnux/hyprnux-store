//! Whether the account is in `wheel`, read after pkexec refused (127): it
//! only picks the text shown. polkit's rule on Arch makes `wheel` the
//! administrators; the group database is read (`getent group wheel`, which
//! is `getgrnam` through NSS), never the process's own groups. Anything
//! that cannot be read is [`Wheel::Unknown`], and the generic text.

use std::time::Duration;

use super::client::Wheel;
use crate::process::{Call, CallClass, Exec, Limits, Program};

const LIMITS: Limits = Limits {
    timeout: Duration::from_secs(5),
    stdout_max: 64 * 1024,
    stderr_max: 4 * 1024,
};

/// `wheel`'s entry: `name:password:gid:member,member`.
const GETENT_WHEEL: Call = Call {
    program: Program::Getent,
    args: &["group", "wheel"],
    class: CallClass::LocalRead,
    limits: LIMITS,
};

/// The account's name (`getpwuid` of the effective uid).
const WHOAMI: Call = Call {
    program: Program::Whoami,
    args: &[],
    class: CallClass::LocalRead,
    limits: LIMITS,
};

/// Reads both through `exec` and decides with [`in_wheel`].
pub fn wheel(exec: &Exec) -> Wheel {
    let read = |call: &Call| {
        exec.run(call)
            .ok()
            .filter(|output| output.status.is_success())
            .and_then(|output| String::from_utf8(output.stdout).ok())
    };
    let (Some(group), Some(user)) = (read(&GETENT_WHEEL), read(&WHOAMI)) else {
        return Wheel::Unknown;
    };
    in_wheel(
        &group,
        user.trim_end_matches('\n'),
        rustix::process::getgid().as_raw(),
    )
}

/// Whether `user`, whose primary group is `gid`, is in the group of
/// `entry` (one line of the group database): listed among its members, or
/// that group is its primary one. An entry that does not read is
/// [`Wheel::Unknown`].
pub fn in_wheel(entry: &str, user: &str, gid: u32) -> Wheel {
    let line = entry.strip_suffix('\n').unwrap_or(entry);
    let fields: Vec<&str> = line.split(':').collect();
    let [name, _, group_gid, members] = fields[..] else {
        return Wheel::Unknown;
    };
    let Ok(group_gid) = group_gid.parse::<u32>() else {
        return Wheel::Unknown;
    };
    if name != "wheel" || user.is_empty() || line.contains('\n') {
        return Wheel::Unknown;
    }
    let listed = members.split(',').any(|member| member == user);
    if listed || group_gid == gid {
        Wheel::Member
    } else {
        Wheel::NotMember
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_listed_account_is_in_wheel() {
        assert_eq!(
            in_wheel("wheel:x:998:ann,alice\n", "alice", 1000),
            Wheel::Member
        );
        assert_eq!(in_wheel("wheel:x:998:alice", "alice", 1000), Wheel::Member);
    }

    #[test]
    fn wheel_as_the_primary_group_is_in_wheel() {
        assert_eq!(in_wheel("wheel:x:998:\n", "alice", 998), Wheel::Member);
    }

    #[test]
    fn an_account_not_listed_is_not_in_wheel() {
        assert_eq!(
            in_wheel("wheel:x:998:ann\n", "alice", 1000),
            Wheel::NotMember
        );
        assert_eq!(in_wheel("wheel:x:998:\n", "alice", 1000), Wheel::NotMember);
        // A name is matched whole.
        assert_eq!(
            in_wheel("wheel:x:998:alice2,ali\n", "alice", 1000),
            Wheel::NotMember
        );
    }

    #[test]
    fn an_entry_that_does_not_read_is_unknown() {
        for entry in [
            "",
            "\n",
            "wheel:x:998\n",
            "wheel:x:abc:alice\n",
            "audio:x:998:alice\n",
            "wheel:x:998:alice\nwheel:x:999:ann\n",
            "wheel:x:998:alice:extra\n",
        ] {
            assert_eq!(in_wheel(entry, "alice", 1000), Wheel::Unknown, "{entry:?}");
        }
        assert_eq!(in_wheel("wheel:x:998:\n", "", 1000), Wheel::Unknown);
    }

    #[test]
    fn a_runner_that_starts_nothing_reads_unknown() {
        assert_eq!(wheel(&Exec::Refuse), Wheel::Unknown);
    }

    #[test]
    fn the_calls_only_read() {
        for call in [GETENT_WHEEL, WHOAMI] {
            assert!(call.program.is_local_read());
            assert!(!call.program.takes_input());
        }
        assert_eq!(GETENT_WHEEL.program.path(), "/usr/bin/getent");
        assert_eq!(GETENT_WHEEL.args, ["group", "wheel"]);
        assert_eq!(WHOAMI.program.path(), "/usr/bin/whoami");
    }
}
