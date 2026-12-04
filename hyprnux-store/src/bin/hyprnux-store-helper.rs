//! The root helper's entry points (`hyprnux-store-helper-update`,
//! `-install`, `-remove`, and the AUR's `-build` and
//! `-install-aur`, whose `install_local` installs a package the person
//! built), one per polkit action, each run by
//! pkexec for its own, and the commit runner (`hyprnux-store-commit`) the
//! transient unit starts (`docs/privileged-helper.md`). Cargo builds this
//! one file under each name; the code is `src/helper/`. `-maintain` is not
//! built until its `unlock` verb is written (`docs/privileged-helper.md` section 4).

// The helper's tests run in the app's test build: built as a test, this
// program is empty.
#![cfg(not(test))]

// The modules the helper uses, at the paths the app's crate has them, and
// nothing else: no UI, bus or network module is part of this program.

// The argv builders: the app's own builders (the plan, the shown command)
// and their re-exports are unused here.
#[allow(dead_code, unused_imports)]
#[path = "../backend/pacman/argv/mod.rs"]
mod argv;
// Only `InstallTarget`'s type is used here; its constructors are the app's.
#[allow(dead_code)]
#[path = "../backend/pacman/index/install_target.rs"]
mod install_target;
// The modules the helper reads its own databases, pacman's local one,
// `pacman-conf`'s repository order and pacman's transcripts with, and only
// the parts of them it uses (`helper-modules/`), and the keyring pre-step's
// checks. What only the app uses of
// them stays unused here.
#[allow(dead_code)]
#[path = "../backend/pacman/conf.rs"]
mod conf;
#[allow(dead_code)]
#[path = "../backend/pacman/estimate.rs"]
mod estimate;
#[allow(dead_code)]
#[path = "../backend/pacman/fnmatch.rs"]
mod fnmatch;
#[allow(dead_code, unused_imports)]
#[path = "helper-modules/questions.rs"]
mod questions;
// The keyring pre-step's checks (its `.PKGINFO` reader included); the
// app's screens for it are `keyring_text.rs`, not part of the helper.
#[allow(dead_code)]
#[path = "../backend/pacman/keyring/mod.rs"]
mod keyring;
#[allow(dead_code)]
#[path = "../backend/stamp.rs"]
mod stamp;
#[allow(dead_code, unused_imports)]
#[path = "helper-modules/syncdb.rs"]
mod syncdb;
#[allow(dead_code)]
#[path = "../backend/types.rs"]
mod types;
#[allow(dead_code)]
#[path = "../backend/pacman/vercmp.rs"]
mod vercmp;
// The checker's answer (`aurcheck/answer.rs`), which `install_aur` reads
// again as root, and its package reader (`aurcheck/package.rs`), which
// `install_local` runs as root on its own copy of the package; the
// checker's other parsers are its own program's, never this one's.
#[path = "../aurcheck"]
mod aurcheck {
    // The checker's plan input (`PlanInput` and its cap) is unused here.
    #[allow(dead_code)]
    pub mod answer;
    pub mod package;
}
// The app's module paths, which these modules name their imports by.
mod backend {
    pub(crate) use crate::{stamp, types};
    pub mod pacman {
        pub(crate) use crate::estimate::{EstimatedPlan, PlanParseError};
        pub(crate) use crate::{argv, conf, keyring, questions, syncdb, vercmp};
        pub mod index {
            pub use crate::install_target::InstallTarget;
        }
    }
}
// The store's table of lockable keys, at the path the app's crate has it:
// the helper reads the locks with the same one. Its key list (`KEYS`) is
// only read through `lock_schema` and `known_key`.
#[path = "../config/schema.rs"]
mod lock_schema;
mod config {
    pub(crate) use crate::lock_schema as schema;
}
// Items only the app's half of the protocol or the tests use stay unused
// here.
#[allow(dead_code)]
#[path = "../helper/mod.rs"]
mod helper;
#[path = "../hex.rs"]
mod hex;
// Identifiers and methods only the app uses stay unused here.
#[allow(dead_code)]
#[path = "../ident.rs"]
mod ident;
// The URL grammar and rules, which the AUR lines' public URLs are read
// through; the store's own fetch URLs stay unused here. Plain parsing: no
// network code.
#[allow(dead_code)]
#[path = "../url.rs"]
mod url;
// The app's half of the elevation, which `process` names (its start of the
// root helper through pkexec): unused here, and none of it reaches this
// program's bytes (scripts/check-release-no-sim.sh).
#[allow(dead_code)]
#[path = "../elevation.rs"]
mod elevation;
// The app's runs are unused here, and `process` expects `Exec::Refuse` to be
// unused outside tests, which a debug helper does use: that expectation does
// not hold in this program.
#[allow(dead_code, unfulfilled_lint_expectations)]
#[path = "../process.rs"]
mod process;
// The app's own rule for a seam's real side is unused here.
#[allow(dead_code)]
#[path = "../seam.rs"]
mod seam;
// The app's Flatpak runs, which `process` checks with `net`: unused here,
// and absent from the packaged entry points, built without `net`.
#[cfg(feature = "net")]
#[allow(dead_code)]
#[path = "../flatpak_argv.rs"]
mod flatpak_argv;

// Fixed when the binary is built, from its `[[bin]]` name: a name that is
// not a family or the runner fails the build. The name it is started under
// is never read.
const ENTRY: helper::Entry = helper::Entry::from_bin_name(env!("CARGO_BIN_NAME"));

fn main() {
    ENTRY.main()
}
