//! The checker as the build's steps use it (`docs/privileged-helper.md`
//! sections 9.2 and 9.7): root parses nothing the AUR produced; the
//! checker does, unprivileged, and root reads its typed answer again.
//! The system's checks are [`system`]; the steps' tests use [`fake`].

use std::os::fd::BorrowedFd;

use super::verb::shared::Announced;
use super::Stop;
use crate::aurcheck::answer::PackageAnswer;
use crate::helper::aur::protocol::NodeIndex;
use crate::ident::PackageFileName;

#[cfg(test)]
pub mod fake;
pub mod system;

/// The checker's modes the build runs, each for one `node` (what a run
/// without an answer names, [`crate::helper::aur::checker::diagnosis`]).
pub trait Checks {
    /// B5 (the reviewed `.SRCINFO`) and B8 (`--printsrcinfo`'s output):
    /// the `srcinfo` mode on `bytes`, its answer read again and the source
    /// rules applied. A refusal is `build_check` with the checker's or the
    /// rule's reason.
    fn srcinfo(&mut self, node: NodeIndex, bytes: &[u8]) -> Result<Announced, Stop>;
    /// B11: the `package` mode on the package `file`, in the output folder
    /// `built`.
    #[allow(
        dead_code,
        reason = "the build's contract: used by its step's file in the parallel slices"
    )]
    fn package(
        &mut self,
        node: NodeIndex,
        built: BorrowedFd<'_>,
        file: &PackageFileName,
    ) -> Result<PackageAnswer, Stop>;
}
