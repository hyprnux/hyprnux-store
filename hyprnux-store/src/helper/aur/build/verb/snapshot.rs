//! B3, the snapshot (contract R2): the section 4 download step (`-Syuw`,
//! no target), then the root plan (`-Sup`, no target); a plan that is not
//! empty refuses `build_check`, `system_outdated`. On success it sets
//! [`Steps::snapshot`](super::shared::Steps::snapshot).
//!
//! Both runs are protocol 1's, on the run folder's `db/` made at B2, and go
//! through protocol 1's [`run_step`]: its lines relayed, `cancel`, end of
//! file and the signals interrupting pacman, no timer. A replacement in the
//! download's transcript counts as an outdated system, as `install_aur`
//! counts it.

use std::io::Write;
use std::os::fd::AsFd;

use super::shared::Snapshot;
use super::RealHost;
use crate::backend::pacman::argv::{Argv, RootSync, Stage};
use crate::backend::pacman::questions::{parse_download, parse_root_plan, DownloadOutcome};
use crate::helper::aur::build::Stop;
use crate::helper::aur::install::aur_refusal;
use crate::helper::aur::protocol::AurReason;
use crate::helper::download::{mutation, run_step, End, Transcript, Watched, Wire};
use crate::helper::transaction::plan_refusal;
use crate::process::MutationStdin;

/// A protocol 1 end as the build answers it.
pub(super) fn stop_of(end: End) -> Stop {
    match end {
        End::Refused(refusal) => Stop::Refused(Box::new(aur_refusal(refusal))),
        End::Cancelled => Stop::Cancelled,
        End::Internal(why) => Stop::Internal(why),
        End::Result(_) => Stop::Internal("a build's pacman run has no result".into()),
    }
}

impl<F: AsFd, W: Write> RealHost<'_, F, W> {
    /// B3.
    pub(super) fn snapshot_step(&mut self) -> Result<(), Stop> {
        self.folders_made()?;
        let id = self.id.transaction().clone();
        let sync = RootSync::new(Vec::new());
        let download = self.pacman_step(Stage::Download, sync.download_step(&id))?;
        let replaced = match parse_download(&download.stdout, &download.stderr, download.exit) {
            DownloadOutcome::Clear { replacements, .. } => !replacements.is_empty(),
            DownloadOutcome::Refused(refusal) => return Err(stop_of(plan_refusal(refusal, None))),
        };
        let plan = self.pacman_step(Stage::RootPlan, sync.plan_step(&id))?;
        let pending = parse_root_plan(&plan.stdout, &plan.stderr, plan.exit)
            .map_err(|refusal| stop_of(plan_refusal(refusal, None)))?;
        if !pending.is_empty() || replaced {
            return Err(Stop::check(AurReason::SystemOutdated));
        }
        self.steps.snapshot = Some(Snapshot);
        Ok(())
    }

    /// One root pacman run of this build's transaction, `argv` held again
    /// to `stage` ([`mutation`]), to its end ([`run_step`]).
    pub(super) fn pacman_step(&mut self, stage: Stage, argv: Argv) -> Result<Transcript, Stop> {
        let run =
            mutation(stage, argv, self.id.transaction(), MutationStdin::Null).map_err(stop_of)?;
        let mut signals = Watched(self.signals);
        let mut wire = Wire {
            lines: &mut *self.lines,
            out: &mut *self.out,
            signals: &mut signals,
        };
        run_step(self.exec, &run, &mut wire).map_err(stop_of)
    }
}

#[cfg(test)]
pub(super) mod tests;
