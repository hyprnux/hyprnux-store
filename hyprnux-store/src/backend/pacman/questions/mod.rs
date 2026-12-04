//! The choices pacman would ask, as refusals.
//!
//! Under `--noconfirm` pacman answers every question with a default:
//! the first of several providers (possibly a 400 MB package), "no" to a
//! conflict, "yes" to an ignored target, to a replacement and to a key
//! import. The store never lets that happen silently. This module reads
//! what pacman printed, **pure parsers over captured output**, and turns
//! each such point into a [`Refusal`] with a plain message; nothing here
//! spawns a process or touches the system.
//!
//! Only the print and download runs take `--noconfirm`. The runs that
//! change the system (the commit, the keyring install) take neither it nor
//! `--ask`: pacman asks on stderr, and the [`CommitGuard`] answers, a pure
//! state machine the helper feeds both streams to.
//!
//! Where each piece plugs in (design, `docs/architecture.md` sections 2a
//! and 3):
//!
//! | Run | Parser | Question surface |
//! |-----|--------|------------------|
//! | print plan (user, `-Sup`) | [`parse_print_plan`], [`parse_plan_failure`] | never asks; only failures: unknown target or repository, dependencies that cannot be met |
//! | download step (root helper, `-Syuw`) | [`parse_download`] | providers, what cannot be upgraded, replacement, corrupted file, key import |
//! | commit (root runner, `-Su`, no refresh; keyring install, `-U`) | [`CommitGuard`] while it runs | yes to the installation question only when the listed packages are the confirmed plan, yes to a confirmed replacement, no to anything else, then stdin closed |
//! | commit, once it ended | [`parse_commit`] | conflicts (first visible here), the question the guard declined, plus a report of what pacman answered |
//! | commit, what it came to | [`commit_outcome`] | the guard's verdict and the report together: a guard refusal wins over the exit code; a change needs the guard's yes and pacman's confirmation line |
//! | download step, with the resolved plan | [`ignored_replaced`] | an ignored dependency another provider took the place of: not refused, said in Advanced |
//! | before any run | [`ignored_targets`] | `IgnorePkg` / `IgnoreGroup` targets, which both runs above accept in silence or answer yes to |
//!
//! Rules that hold everywhere:
//!
//! - **Two streams.** stdout and stderr are parsed apart: in a merged
//!   capture the `error:` lines land on the question line, whose newline is
//!   still in stdout's buffer.
//! - **Fail closed.** A stdout line that ends like a prompt and matches no
//!   known shape is [`Refusal::UnknownQuestion`]; a transcript that could
//!   not be read safely is [`Refusal::Unreadable`].
//! - **Positive evidence.** The wording read here is pacman 7.1's, C locale.
//!   Whoever starts the run must set `LC_ALL=C` itself (the process seam,
//!   the helper and the commit runner: pkexec and `systemd-run` both pass
//!   `LANG` on), but the parsers do not rely on it: a run that succeeded
//!   without the line it must show (the confirmation, or "there is nothing
//!   to do") is [`OutputProblem::Unrecognised`], never "nothing was asked".
//! - **Bounded and clean.** See [`scan`]: byte, line and line-length caps;
//!   escapes and control characters removed and counted.
//! - **Untrusted names.** Every name that can reach a command line is
//!   validated ([`crate::ident`]); the rest is [`ShownText`], display only.
//! - **Plans come from print mode's own format**, never from the package
//!   list pacman prints before its installation question (its layout
//!   depends on the user's `VerbosePkgLists`). The commit guard reads that
//!   list in both layouts, only to compare it with the confirmed plan, and
//!   says no to anything it cannot read whole.
//!
//! Conflicts that can be told before any run are not read here: the
//! [`early_conflict`](super::early_conflict) check reads the databases and
//! raises the same [`Refusal::Conflict`] at [`Stage::Preview`].
//!
//! A key import never happens: the download step passes `--ask 64`, which
//! inverts pacman's default answer to that one question. The run then fails
//! with the question still on stdout, and [`parse_download`] reads it as
//! [`Refusal::KeyImport`] whatever the exit code says. At the commit and
//! the keyring install the guard answers no to it (or stdin is already
//! closed, which pacman reads as no).

mod commit;
mod download;
mod failure;
mod guard;
mod ignored;
mod outcome;
mod plan;
mod prompt;
#[cfg(test)]
mod recorded;
mod refusal;
mod render;
#[cfg(test)]
mod replay;
mod scan;
mod shown;
mod skipped;
mod walk;

#[cfg(test)]
mod tests;

// Re-exported for the planner, which does not exist yet (`main.rs` allows
// the unused imports until it does).
pub use commit::{parse_commit, CommitReport, Ending};
pub use download::{parse_download, DownloadOutcome};
pub use guard::{
    CommitGuard, GuardAnswer, GuardPlan, GuardRefusal, GuardVerdict, PlannedPackage, Reply,
    PROCEED_INSTALL,
};
pub use ignored::{ignored_targets, GroupedTarget};
pub use outcome::{commit_outcome, CommitOutcome};
pub use plan::{
    parse_built_plan, parse_plan_failure, parse_print_plan, parse_removal_plan, parse_root_plan,
    RootPlanLine,
};
pub use refusal::{
    BrokenDep, Chosen, Exit, IgnoredBy, IgnoredTarget, MissingDep, OutputProblem, PkgVersion,
    ProviderOption, Refusal, Replacement,
};
pub use render::{removals_text, RefusalText, Stage};
pub use scan::{scan as scan_output, MAX_LINES, MAX_LINE_BYTES, MAX_STREAM_BYTES};
pub use shown::ShownText;
pub use skipped::{ignored_replaced, IgnoredReplaced, PlanProvider};
