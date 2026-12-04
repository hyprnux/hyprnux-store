//! Whether the person's account is an administrator's: whether it may
//! install Flatpak apps for everyone.
//!
//! The rule is polkit's own (Arch's `50-default.rules`, `isInGroup`): the
//! account is an administrator when the group list of its **name** holds
//! `wheel`, read by `getgrouplist(name, primary gid)` from the group
//! database. The process's own groups are never what decides: an account
//! added to `wheel` since it logged in has the old ones, and would be
//! taken for a standard account here while polkit lets it through (the
//! other way round, one taken out of `wheel` would still be shown the
//! choice and refused by polkit, which the runner says in a fixed phrase).
//!
//! Nothing is decided here that polkit does not decide again: the answer
//! only chooses what the window offers, and refuses a run for everyone
//! before it starts. The answer is read when it is asked for, never kept.

#[cfg(test)]
use std::sync::Arc;

/// The group whose members polkit takes for administrators on Arch.
pub const ADMIN_GROUP: &str = "wheel";

/// Where the answer is read: the system's group database, or a test's.
#[derive(Debug, Clone, Default)]
pub enum Accounts {
    /// The effective user's account. In a test build it answers
    /// « standard » without reading anything: a test never depends on the
    /// groups of the machine it runs on.
    #[default]
    Real,
    #[cfg(test)]
    Fixture(Arc<dyn Groups + Send + Sync>),
}

impl Accounts {
    /// Whether the account is an administrator's.
    pub fn is_admin(&self) -> bool {
        match self {
            Self::Real => {
                if cfg!(test) {
                    return false;
                }
                is_admin_in(&SystemGroups)
            }
            #[cfg(test)]
            Self::Fixture(groups) => is_admin_in(groups.as_ref()),
        }
    }
}

/// The reads the rule is made of, each one call of the C library on the
/// system.
pub trait Groups: std::fmt::Debug {
    /// The effective uid's account: its name and primary gid
    /// (`getpwuid_r`). `None` when there is none.
    fn account(&self) -> Option<(std::ffi::CString, u32)>;
    /// The groups of the account `name` whose primary group is `gid`, as the
    /// group database lists them (`getgrouplist`). `None` when it cannot be
    /// read.
    fn of_account(&self, name: &std::ffi::CStr, gid: u32) -> Option<Vec<u32>>;
    /// The gid of the group `name` (`getgrnam_r`).
    fn gid_of(&self, name: &std::ffi::CStr) -> Option<u32>;
}

/// The rule: the account's name, its group list, and `wheel` in it. Any
/// read that fails answers « standard ».
pub fn is_admin_in(groups: &dyn Groups) -> bool {
    let Some(wheel) = std::ffi::CString::new(ADMIN_GROUP)
        .ok()
        .and_then(|name| groups.gid_of(&name))
    else {
        return false;
    };
    let Some((name, gid)) = groups.account() else {
        return false;
    };
    groups
        .of_account(&name, gid)
        .is_some_and(|list| list.contains(&wheel))
}

/// The most bytes a password or group entry is read into.
const ENTRY_BYTES_MAX: usize = 1 << 20;
/// The most groups an account's list is read with.
const GROUPS_MAX: usize = 65_536;

/// The system's group database, through the C library.
#[derive(Debug)]
struct SystemGroups;

impl Groups for SystemGroups {
    fn account(&self) -> Option<(std::ffi::CString, u32)> {
        let uid = rustix::process::geteuid().as_raw();
        let mut buffer = vec![0_u8; 4096];
        loop {
            // SAFETY: an all-zero `passwd` is a valid value of a plain C
            // struct of pointers and integers; `getpwuid_r` fills it.
            let mut entry: libc::passwd = unsafe { std::mem::zeroed() };
            let mut found: *mut libc::passwd = std::ptr::null_mut();
            // SAFETY: every pointer is to memory this frame owns and
            // outlives the call: `entry`, `found`, and `buffer` with its
            // true length. The strings `entry` points to live in `buffer`.
            let done = unsafe {
                libc::getpwuid_r(
                    uid,
                    &mut entry,
                    buffer.as_mut_ptr().cast(),
                    buffer.len(),
                    &mut found,
                )
            };
            if done == libc::ERANGE && buffer.len() < ENTRY_BYTES_MAX {
                buffer.resize(buffer.len() * 2, 0);
                continue;
            }
            if done != 0 || found.is_null() || entry.pw_name.is_null() {
                return None;
            }
            // SAFETY: `pw_name` is not null and points to a NUL-terminated
            // string inside `buffer`, still alive; it is copied out here.
            let name = unsafe { std::ffi::CStr::from_ptr(entry.pw_name) }.to_owned();
            return Some((name, entry.pw_gid));
        }
    }

    fn of_account(&self, name: &std::ffi::CStr, gid: u32) -> Option<Vec<u32>> {
        let mut room: usize = 64;
        loop {
            let mut list: Vec<libc::gid_t> = vec![0; room];
            let mut count = libc::c_int::try_from(room).ok()?;
            // SAFETY: `name` is a NUL-terminated string; `list` has room
            // for `count` gids, the number passed; `count` is this frame's.
            // On a list too long, glibc writes the number needed in `count`
            // and nothing past `room` entries.
            let done =
                unsafe { libc::getgrouplist(name.as_ptr(), gid, list.as_mut_ptr(), &mut count) };
            let count = usize::try_from(count).ok()?;
            if done >= 0 {
                list.truncate(count.min(room));
                return Some(list);
            }
            if count <= room || count > GROUPS_MAX {
                return None;
            }
            room = count;
        }
    }

    fn gid_of(&self, name: &std::ffi::CStr) -> Option<u32> {
        let mut buffer = vec![0_u8; 4096];
        loop {
            // SAFETY: an all-zero `group` is a valid value of a plain C
            // struct of pointers and integers; `getgrnam_r` fills it.
            let mut entry: libc::group = unsafe { std::mem::zeroed() };
            let mut found: *mut libc::group = std::ptr::null_mut();
            // SAFETY: `name` is NUL-terminated; every other pointer is to
            // memory this frame owns and outlives the call, `buffer` with
            // its true length.
            let done = unsafe {
                libc::getgrnam_r(
                    name.as_ptr(),
                    &mut entry,
                    buffer.as_mut_ptr().cast(),
                    buffer.len(),
                    &mut found,
                )
            };
            if done == libc::ERANGE && buffer.len() < ENTRY_BYTES_MAX {
                buffer.resize(buffer.len() * 2, 0);
                continue;
            }
            if done != 0 || found.is_null() {
                return None;
            }
            return Some(entry.gr_gid);
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::ffi::{CStr, CString};

    const WHEEL: u32 = 998;
    const USERS: u32 = 984;
    const PERSON: u32 = 1000;

    /// A group database of one account, and the groups its process was
    /// started with (`getgroups`): those are what an older login left, and
    /// the rule must never read them.
    #[derive(Debug, Clone)]
    pub struct Database {
        /// `None`: no account for the effective uid.
        pub name: Option<&'static str>,
        /// What `getgrouplist` lists for the account.
        pub account_groups: Vec<u32>,
        /// What `getgroups` would answer for the process: never read.
        pub process_groups: Vec<u32>,
        /// Whether the group database has `wheel`.
        pub has_wheel: bool,
    }

    impl Groups for Database {
        fn account(&self) -> Option<(CString, u32)> {
            Some((CString::new(self.name?).ok()?, PERSON))
        }

        fn of_account(&self, name: &CStr, gid: u32) -> Option<Vec<u32>> {
            // Asked by the account's own name and primary group, as polkit
            // asks.
            assert_eq!(Some(name.to_str().ok()?), self.name);
            assert_eq!(gid, PERSON);
            Some(self.account_groups.clone())
        }

        fn gid_of(&self, name: &CStr) -> Option<u32> {
            (name.to_bytes() == b"wheel" && self.has_wheel).then_some(WHEEL)
        }
    }

    /// An account whose name lists `wheel`, or not.
    pub fn accounts(admin: bool) -> Accounts {
        let groups = if admin {
            vec![PERSON, WHEEL]
        } else {
            vec![PERSON]
        };
        Accounts::Fixture(Arc::new(Database {
            name: Some("person"),
            account_groups: groups.clone(),
            process_groups: groups,
            has_wheel: true,
        }))
    }

    fn database(account: &[u32], process: &[u32]) -> Database {
        Database {
            name: Some("person"),
            account_groups: account.to_vec(),
            process_groups: process.to_vec(),
            has_wheel: true,
        }
    }

    #[test]
    fn an_account_added_to_wheel_since_its_login_is_an_administrator() {
        // `getgroups` has no `wheel` (the login came before), the group
        // database lists it for the account's name: polkit says yes, so
        // does the store.
        let added = database(&[PERSON, USERS, WHEEL], &[PERSON, USERS]);
        assert!(!added.process_groups.contains(&WHEEL));
        assert!(is_admin_in(&added));
        // The other way round: `wheel` only in the process's groups (taken
        // out since the login) is no administrator.
        let removed = database(&[PERSON, USERS], &[PERSON, USERS, WHEEL]);
        assert!(!is_admin_in(&removed));
    }

    #[test]
    fn any_read_that_fails_is_a_standard_account() {
        assert!(!is_admin_in(&Database {
            name: None,
            ..database(&[WHEEL], &[WHEEL])
        }));
        assert!(!is_admin_in(&Database {
            has_wheel: false,
            ..database(&[WHEEL], &[WHEEL])
        }));
        assert!(!is_admin_in(&database(&[], &[])));
    }

    #[test]
    fn a_test_never_reads_the_machines_groups() {
        assert!(!Accounts::Real.is_admin());
        assert!(accounts(true).is_admin());
        assert!(!accounts(false).is_admin());
    }

    #[test]
    fn the_rule_reads_the_group_database_never_the_process_groups() {
        let source = include_str!("admin.rs");
        let code = source.split("#[cfg(test)]\npub mod tests").next().unwrap();
        assert!(code.contains("libc::getgrouplist("));
        assert!(code.contains("libc::getpwuid_r("));
        for never in ["libc::getgroups(", "rustix::process::getgroups("] {
            assert!(!code.contains(never), "{never}");
        }
    }
}
