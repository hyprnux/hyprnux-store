//! `hyprnux-store-aurbuild-stage`, the stage program
//! (`docs/privileged-helper.md` section 9.3): container root in every AUR
//! build container, never on the host. Not a pkexec target and no polkit
//! action: systemd-nspawn starts it as the container's second process
//! (`--as-pid2`) from a read-only bind of `/usr/lib/hyprnux-store`. Its
//! code is `src/helper/aur/stage/`; this file adds the system calls a test
//! cannot make (`aurbuild-stage/system.rs`). It reports through its exit
//! code and the export's fixed-name files only.

// The stage's tests run in the app's test build: built as a test, this
// program is empty.
#![cfg(not(test))]

// The modules the stage uses, at the paths the app's crate has them, and
// nothing else: no network, UI or bus code, and none of the root helper.

#[path = "../cloexec.rs"]
mod cloexec;
#[path = "../hex.rs"]
mod hex;
// Identifiers and methods only the app uses stay unused here.
#[allow(dead_code)]
#[path = "../ident.rs"]
mod ident;
// The rtnetlink reader, for the namespace check only; its namespace
// helpers are root's.
#[allow(dead_code)]
#[path = "../helper/aur/net/netlink.rs"]
mod netlink;
// The test-only helpers of the stage's modules stay unused here.
#[allow(dead_code)]
#[path = "../helper/aur/stage/mod.rs"]
mod stage;
#[path = "aurbuild-stage/system.rs"]
mod system;
// The app's module paths, which these modules name their imports by.
mod helper {
    pub mod aur {
        pub mod net {
            pub(crate) use crate::netlink;
        }
    }
}

use std::process::ExitCode;

use stage::tree::Tree;
use stage::StageExit;

fn main() -> ExitCode {
    match stage::steps::run(&mut system::System::new(), &Tree::new("/")) {
        Ok(()) => ExitCode::from(StageExit::Done as u8),
        Err(why) => {
            eprintln!("hyprnux-store-aurbuild-stage: {why}");
            ExitCode::from(why.exit() as u8)
        }
    }
}
