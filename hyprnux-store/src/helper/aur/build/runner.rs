//! One container step run to its end (`docs/privileged-helper.md` sections
//! 9.2 and 9.3): the interface every step uses ([`Containers`]), the
//! system's runner ([`system`]) and, for the steps' tests, a scripted one
//! ([`fake`]).
//!
//! A run, whoever does it:
//! 1. writes [`StepRun::plan`] at [`paths::stage_plan`](super::paths::stage_plan)
//!    (root, 0644, `O_EXCL | O_NOFOLLOW`) in the run folder's 0755 `stage/`:
//!    it holds no secret, and the unmapped container root reads it
//!    through its read-only bind;
//! 2. starts [`StepRun::argv`];
//! 3. hands each console line to [`StepIo::relay`], already cut and
//!    cleaned (`line`, on the stream it came from, `stdout` or `stderr`);
//! 4. stops the container on a cancel ([`StepIo::cancelled`]) or past its
//!    deadline (the step's `RuntimeMaxSec`, and the build's totals: 2 h of
//!    `Fetch`, 4 h of `Build`);
//! 5. maps the stage program's exit to a [`Stop`];
//! 6. collects the export ([`super::export::collect`]) as
//!    [`StepRun::export`] says, from the step's tree.

use std::os::fd::BorrowedFd;

use super::container::ContainerArgv;
use super::export::{Collected, FetchSource};
use super::folders::Folders;
use super::Stop;
use crate::helper::aur::stage::plan::StagePlan;
use crate::helper::protocol::RelayedLine;

#[cfg(test)]
pub mod fake;
pub mod system;

/// What a step's container hands back, and where root copies it.
#[allow(
    dead_code,
    reason = "the build's contract: used by its step's file in the parallel slices"
)]
pub enum Export<'a> {
    /// `Init` and `Prep(n)`: nothing; any export refuses.
    Nothing,
    /// `Fetch(n)`: exactly these sources, copied into `dest` (the work
    /// folder's `src/<n>`), `budget` lowered by their bytes.
    Fetch {
        sources: &'a [FetchSource],
        dest: BorrowedFd<'a>,
        budget: &'a mut u64,
    },
    /// `Evaluate(n)`: the `.SRCINFO` bytes, nothing else.
    Evaluate,
    /// `Build(n)`: the packages, copied into `dest` (the output folder),
    /// `budget` lowered by their bytes.
    Build {
        dest: BorrowedFd<'a>,
        budget: &'a mut u64,
    },
}

/// One step to run.
pub struct StepRun<'a> {
    /// From [`super::container`]: it names the build and the step.
    pub argv: ContainerArgv,
    /// The stage program's plan for this step.
    pub plan: StagePlan,
    pub export: Export<'a>,
}

/// The build's side of a running step: its cancels and its relay.
pub trait StepIo {
    /// The descriptors whose readiness may stop the step: the signals'
    /// and the app's.
    #[allow(
        dead_code,
        reason = "the build's contract: used by its step's file in the parallel slices"
    )]
    fn watched(&self) -> [BorrowedFd<'_>; 2];
    /// `Err(Stop::Cancelled)` once `cancel`, end of file or a signal came;
    /// the protocol's refusal on any other line.
    fn cancelled(&mut self) -> Result<(), Stop>;
    /// One console line, sent as `line`.
    fn relay(&mut self, line: RelayedLine) -> Result<(), Stop>;
}

/// Runs steps.
pub trait Containers {
    /// Runs `run` to its end in `folders`' build: `Ok(None)` for
    /// [`Export::Nothing`], else what it exported.
    ///
    /// - a cancel: the container gets `SIGTERM` through its pidfd
    ///   (`SIGKILL` 10 s later); `Err(Stop::Cancelled)`;
    /// - past a deadline: the same stop, refused `build_failed`, `timeout`;
    /// - the stage program's own refusal: `build_failed` or `build_check`
    ///   with its reason; any other end: `build_failed`, `step_failed`;
    /// - an export that is not what the step exports: `build_failed`,
    ///   `export`.
    fn run(
        &mut self,
        folders: &Folders,
        io: &mut dyn StepIo,
        run: StepRun<'_>,
    ) -> Result<Option<Collected>, Stop>;
}
