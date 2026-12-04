//! The download step: `pacman --dbpath <private> -Syuw --needed --noconfirm
//! -- <targets>`, run by the root helper before the point of no return
//! (design, section 3, download step).
//!
//! It installs nothing, but it resolves the targets, so it is
//! where pacman shows the questions `--noconfirm` would answer for it: which
//! provider to take, what cannot be upgraded, a replacement, a damaged file
//! in the cache, a key to import. [`parse_download`] reads the transcript (the
//! two streams kept apart, a merged capture glues `error:` lines onto the
//! question line) and turns each of those into a [`Refusal`], so the
//! confirmation screen is never reached with a choice made silently.
//!
//! What this step **cannot** show: conflicts (`-w` forces pacman's
//! `NOCONFLICTS`, so they surface only when the commit prepares its
//! transaction, [`parse_commit`](super::parse_commit)) and an `IgnorePkg`
//! target (accepted without a word under `-w`; checked beforehand by
//! [`ignored_targets`](super::ignored_targets)).

use super::failure::{from_failure, refusal_of};
use super::refusal::{Exit, OutputProblem, Refusal, Replacement};
use super::scan::scan;
use super::walk::{walk, Event};

/// What the download step tells the planner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DownloadOutcome {
    /// Nothing was asked that needs a decision: the confirmation may go on.
    Clear {
        /// Packages pacman replaces (`Replace X with repo/Y`): not refused,
        /// but shown with the plan.
        replacements: Vec<Replacement>,
        /// Lines of both streams that matched nothing and were skipped (a
        /// count only; nearly every line of a normal run is one).
        ignored_lines: usize,
        /// pacman said `there is nothing to do`: no package list was shown.
        nothing_to_do: bool,
    },
    /// The plan is refused. The download step installs nothing, but under `--noconfirm`
    /// it has already done what pacman answers yes to: a key import (see
    /// [`Refusal::KeyImport`]), the deletion of a damaged cache file
    /// ([`Refusal::Corrupted`]), and the download into the real package
    /// cache.
    Refused(Refusal),
}

/// Reads the transcript of the download step: the helper's captured stdout,
/// stderr and exit.
///
/// Plugs in where the planner receives the helper's `synced` answer, before
/// it re-plans and asks for the user's confirmation. A refusal there ends
/// the job with nothing installed.
///
/// Decision order: the first question in the stream that is a refusal; else
/// output that could not be read safely ([`Refusal::Unreadable`]); else, if
/// pacman failed, why ([`Refusal::NotFound`], [`Refusal::Unresolvable`],
/// [`Refusal::Failed`]...); else, a success that never showed its
/// confirmation (`Proceed with download?`) or `there is nothing to do` is
/// not understood (another language, other wording) and is refused as
/// [`OutputProblem::Unrecognised`]; else clear. A line that ends like a
/// prompt and is not known is [`Refusal::UnknownQuestion`], never ignored.
pub fn parse_download(stdout: &[u8], stderr: &[u8], exit: Exit) -> DownloadOutcome {
    let out = scan(stdout);
    let err = scan(stderr);
    let walked = walk(&out.lines);

    let mut replacements = Vec::new();
    for found in &walked.found {
        if let Event::Replace(replacement) = &found.event {
            replacements.push(replacement.clone());
        } else if let Some(refusal) = refusal_of(found, &walked.found, &err.lines) {
            return DownloadOutcome::Refused(refusal);
        }
    }
    if let Some(problem) = out.problems.first().or_else(|| err.problems.first()) {
        return DownloadOutcome::Refused(Refusal::Unreadable(problem));
    }
    if !exit.success() {
        return DownloadOutcome::Refused(from_failure(&walked.found, &err.lines, exit));
    }
    if !walked.confirmed(&Event::ProceedDownload) {
        return DownloadOutcome::Refused(Refusal::Unreadable(OutputProblem::Unrecognised));
    }
    DownloadOutcome::Clear {
        replacements,
        ignored_lines: walked.ignored_lines + err.lines.len(),
        nothing_to_do: walked.nothing_to_do,
    }
}
