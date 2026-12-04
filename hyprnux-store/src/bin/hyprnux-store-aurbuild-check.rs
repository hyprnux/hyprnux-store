//! The AUR checker, `hyprnux-store-aurbuild-check`
//! (`docs/privileged-helper.md` section 9.7), run by the root helper through
//! `systemd-run --pipe` as `hyprnux-aurbuild`. The code is `src/aurcheck/`.

// The checker's tests run in the app's test build: built as a test, this
// program is empty.
#![cfg(not(test))]

// The modules the checker uses, at the paths the app's crate has them, and
// nothing else: no helper, keyring, process, bus, UI or network module is
// part of this program.
#[allow(dead_code, unused_imports)]
#[path = "../backend/pacman/argv/mod.rs"]
mod argv;
#[allow(dead_code)]
#[path = "../aurcheck/mod.rs"]
mod aurcheck;
#[path = "../cloexec.rs"]
mod cloexec;
#[path = "../hex.rs"]
mod hex;
#[allow(dead_code)]
#[path = "../ident.rs"]
mod ident;
#[allow(dead_code)]
#[path = "../backend/pacman/index/install_target.rs"]
mod install_target;
// The app's own rule for a seam's real side is unused here.
#[allow(dead_code)]
#[path = "../seam.rs"]
mod seam;
#[allow(dead_code)]
#[path = "../url.rs"]
mod url;
#[allow(dead_code)]
#[path = "../backend/pacman/vercmp.rs"]
mod vercmp;
// The `.SRCINFO` reader and the two modules it reads with: none of the
// recipe module's policy, fetch or pin code.
#[path = "../aur_recipe"]
mod aur_recipe {
    #[allow(dead_code)]
    pub mod source;
    #[allow(dead_code)]
    pub mod srcinfo;
    #[allow(dead_code)]
    pub mod sum;
}
mod backend {
    pub mod pacman {
        pub(crate) use crate::argv;
        pub(crate) use crate::vercmp;
        pub mod index {
            pub use crate::install_target::InstallTarget;
        }
    }
}

fn main() {
    // A debug build's sandbox ([`aurcheck::plan::program`]); a release
    // build reads no variable, and its bytes hold no name of one.
    #[cfg(debug_assertions)]
    let sandbox = std::env::var_os("HYPRNUX_STORE_ROOT").map(std::path::PathBuf::from);
    #[cfg(not(debug_assertions))]
    let sandbox = None;
    // Before anything else is read: no group but its own. A debug build's
    // sandbox runs as the person testing it, with their groups; a release
    // build always checks.
    if sandbox.is_none() && !groups_are_own() {
        eprintln!("hyprnux-store-aurbuild-check: refuses to run with a group not its own");
        std::process::exit(aurcheck::CheckExit::Groups as i32);
    }
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    let euid = rustix::process::geteuid().as_raw();
    let stdin = std::io::stdin().lock();
    let mut stdout = std::io::stdout().lock();
    // A debug build's sandbox has no unit around it: nothing to try.
    let tried = sandbox.is_none();
    let exit = aurcheck::run(
        &args,
        euid,
        sandbox,
        &mut |family| {
            if tried {
                socket_tried(family)
            } else {
                Err(rustix::io::Errno::AFNOSUPPORT)
            }
        },
        stdin,
        &mut stdout,
    );
    std::process::exit(exit as i32)
}

/// A socket of `family` tried here: `Ok` when it opened (and it is closed
/// at once), else the call's error.
fn socket_tried(family: rustix::net::AddressFamily) -> rustix::io::Result<()> {
    use rustix::net::{socket_with, SocketFlags, SocketType};
    socket_with(family, SocketType::DGRAM, SocketFlags::CLOEXEC, None).map(drop)
}

/// [`aurcheck::own_groups_only`] on this process: one `getgroups` into a
/// buffer on the stack, and its real gid.
fn groups_are_own() -> bool {
    let mut groups: [libc::gid_t; aurcheck::GROUPS_MAX] = [0; aurcheck::GROUPS_MAX];
    // SAFETY: the buffer holds `GROUPS_MAX` gids, the size the call is
    // given; it writes no more (more groups fail it with `EINVAL`).
    let listed =
        unsafe { libc::getgroups(aurcheck::GROUPS_MAX as libc::c_int, groups.as_mut_ptr()) };
    aurcheck::own_groups_only(listed, &groups, rustix::process::getgid().as_raw())
}
