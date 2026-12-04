//! The helper's part of `src/backend/pacman/questions/`: the download
//! transcript, the print-mode plans (the AUR build's dependencies' too), the commit guard and what a commit
//! came to. The
//! app's texts and the replayed recordings are not part of the helper.

#[path = "../../backend/pacman/questions/commit.rs"]
mod commit;
#[path = "../../backend/pacman/questions/download.rs"]
mod download;
#[path = "../../backend/pacman/questions/failure.rs"]
mod failure;
#[path = "../../backend/pacman/questions/guard.rs"]
mod guard;
#[path = "../../backend/pacman/questions/outcome.rs"]
mod outcome;
#[path = "../../backend/pacman/questions/plan.rs"]
mod plan;
#[path = "../../backend/pacman/questions/prompt.rs"]
mod prompt;
#[path = "../../backend/pacman/questions/refusal.rs"]
mod refusal;
#[path = "../../backend/pacman/questions/scan.rs"]
mod scan;
#[path = "../../backend/pacman/questions/shown.rs"]
mod shown;
#[path = "../../backend/pacman/questions/walk.rs"]
mod walk;

pub use commit::{parse_commit, CommitReport, Ending};
pub use download::{parse_download, DownloadOutcome};
pub use guard::{CommitGuard, GuardPlan, GuardRefusal, GuardVerdict};
pub use outcome::{commit_outcome, CommitOutcome};
pub use plan::{
    parse_built_plan, parse_print_plan, parse_removal_plan, parse_root_plan, BuiltPlanLine,
    RootPlanLine,
};
pub use refusal::{Exit, OutputProblem, PkgVersion, Refusal, Replacement};
pub use scan::{scan as scan_output, MAX_LINE_BYTES, MAX_STREAM_BYTES};
pub use shown::ShownText;
