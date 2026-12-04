//! The one seam a confirmed package leaves the app through: the root
//! helper's `install_local`, which takes the package on its stdin.
//!
//! The runner asks the person first (name, version, fingerprint, and that
//! install scripts run as root when the package has an `.INSTALL`), and only
//! then calls [`LocalInstaller::install`] with the very values it showed
//! ([`LocalInstall`]) and the file it hashed. The implementation owns
//! everything past that: the polkit prompt, the stream, the answer, and the
//! reports of the password and of the point of no return
//! ([`Progress`](crate::planner::Progress)).

use std::fs::File;

use crate::planner::aur_runner::local::LocalInstall;
use crate::planner::aur_runner::AurRunner;
use crate::planner::job::JobContext;
use crate::planner::{StepEnd, StoreError};

/// Installs one confirmed package as root.
pub trait LocalInstaller: Send + Sync {
    /// Streams `file` (the open file that was hashed, from its start) to
    /// the helper and waits for its answer. Reports the password and the
    /// point of no return through `context`, as a root step does.
    fn install(
        &self,
        install: &LocalInstall,
        file: File,
        context: &JobContext,
    ) -> Result<StepEnd, StoreError>;
}

/// The real one: the AUR runner's `install_local`, through pkexec.
impl LocalInstaller for AurRunner {
    fn install(
        &self,
        install: &LocalInstall,
        file: File,
        context: &JobContext,
    ) -> Result<StepEnd, StoreError> {
        self.install_local(install, file, context)
    }
}
