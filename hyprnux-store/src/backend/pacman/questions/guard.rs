//! The commit guard: the only bytes the root helper writes on the stdin of
//! a run that changes the system (design, section 7, "The commit guard").
//!
//! The commit (`-Su`) and the keyring install (`-U`) run without
//! `--noconfirm` and without `--ask`, so pacman asks its questions on stderr
//! and reads the answers from a pipe the helper owns ([`super::prompt`] has
//! what pacman 7.1 writes). The helper feeds both of pacman's streams to a
//! [`CommitGuard`] as they come and writes what it returns. The guard fails
//! closed:
//!
//! - **`:: Proceed with installation? [Y/n] `** (for `-Rs`, **`:: Do you
//!   want to remove these packages? [Y/n] `**), the exact line of the plan's
//!   own verb: `y\n` only when the `Packages (N)` list pacman printed just before it, in either
//!   of its two layouts, is exactly the confirmed plan (every name and
//!   version, the repository too where the table shows it, the packages a
//!   confirmed replacement removes, nothing else), and stdin is closed right
//!   after. Any later prompt (a key import, a corrupted file) reads end of
//!   file, which pacman's yes/no question takes as no. On any difference:
//!   `n\n` and close.
//! - **`:: Replace A with repo/B? [Y/n] `**: `y\n` when that pair is one of
//!   the confirmed replacements, once each; stdin stays open for the
//!   installation question.
//! - **Any other prompt** (a conflict, a provider menu, an ignored target,
//!   what cannot be upgraded, a key import, an unknown question), and a
//!   stderr line too long to read whole: `n\n`, then close, and the verdict
//!   is a refusal.
//!   pacman refuses a selection it cannot read and asks again, and that
//!   second read meets end of file; its installation question then reads end
//!   of file too, so nothing is installed.
//!
//! It never writes an empty line (that would take a prompt's default), and
//! never answers the same prompt twice. A prompt is a stderr line with no
//! `\n` yet that ends like one; text that follows a prompt on its line
//! before the guard answered means pacman went on without asking stdin, and
//! is a refusal too.
//!
//! **What the helper must do around it.** Keep stdout and stderr apart.
//! After each read from stderr, drain stdout without blocking before
//! passing the stderr bytes in: pacman flushes stdout before it writes a
//! yes/no prompt (`question` in `src/pacman/util.c` calls `fflush(stdout)`
//! first), so the list the installation question is about is then in the
//! pipe. Close stdin when an answer says so. Once pacman exited, read the
//! final verdict with the commit report through
//! [`commit_outcome`](super::commit_outcome): a refusal wins over the exit
//! code. Answer the request with `changed` on a refusal, except a
//! [`GuardRefusal::Question`] that pacman then stops on with the system
//! unchanged (a conflict, a provider menu): that is the question's own
//! refusal (`question`, or `protected`).

use super::plan::RootPlanLine;
use super::prompt::prompt_end;
use super::refusal::{PkgVersion, Replacement};
use super::scan::MAX_STREAM_BYTES;
use super::shown::ShownText;
use crate::backend::pacman::argv::ARCH_KEYRING;
use crate::helper::aur::outcome::HashedAurOutcome;
use crate::helper::aur::protocol::AurPlanLine;
use crate::helper::keyring::KeyringConsent;
use crate::helper::outcome::HashedOutcome;
use crate::ident::{PackageName, RepoName};

/// The installation question, exactly as pacman 7.1 writes it in the C
/// locale with colours off (`sync_prepare_execute` in `src/pacman/sync.c`,
/// shared by `-S` and `-U`).
pub const PROCEED_INSTALL: &str = ":: Proceed with installation? [Y/n] ";

/// The removal question, the `-Rs` commit's counterpart of
/// [`PROCEED_INSTALL`] (`pacman_remove` in `src/pacman/remove.c`).
pub const PROCEED_REMOVE: &str = ":: Do you want to remove these packages? [Y/n] ";

/// Most bytes of stderr's current line the guard holds. It reads that line
/// again after each chunk, so the bound stays small: pacman's prompts and
/// messages there are short lines (the long `Packages (N)` list is on
/// stdout, kept whole up to [`MAX_STREAM_BYTES`]).
const MAX_STDERR_LINE_BYTES: usize = 16 * 1024;

/// One package the confirmed plan installs or upgrades.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedPackage {
    /// The repository the table shows (`repo/name`): `Some` for a sync
    /// package, `None` for a file installed with `-U`, which has none.
    pub repo: Option<RepoName>,
    pub name: PackageName,
    /// The version to install, `[epoch:]version-release`.
    pub version: String,
}

/// What pacman may list before the installation question: the confirmed
/// plan, the packages its confirmed replacements remove (with their
/// installed versions, as the list shows them), and those replacements.
///
/// **Only a hashed line makes one** ([`GuardPlan::of`], and for the keyring
/// install [`GuardPlan::of_keyring`], from the consent to a hashed offer):
/// the guard answers yes to exactly what the person confirmed by its hash,
/// never to a plan built some other way. Tests have their own constructor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuardPlan {
    installs: Vec<PlannedPackage>,
    removals: Vec<PkgVersion>,
    replacements: Vec<Replacement>,
    /// The one proceed question this plan says yes to: [`PROCEED_REMOVE`]
    /// for a `remove`, [`PROCEED_INSTALL`] otherwise.
    proceed: &'static str,
}

impl GuardPlan {
    fn new(
        installs: Vec<PlannedPackage>,
        removals: Vec<PkgVersion>,
        replacements: Vec<Replacement>,
        proceed: &'static str,
    ) -> Self {
        Self {
            installs,
            removals,
            replacements,
            proceed,
        }
    }

    /// The plan of an `outcome` line as it was sent and hashed: its plan
    /// lines, the packages it removes with their installed versions, and its
    /// replacements. A `remove` answers the removal question, every other
    /// verb the installation question.
    pub fn of(hashed: &HashedOutcome) -> Self {
        let outcome = hashed.outcome();
        let proceed = if outcome.verb == "remove" {
            PROCEED_REMOVE
        } else {
            PROCEED_INSTALL
        };
        Self::new(
            outcome
                .plan
                .iter()
                .map(|line| PlannedPackage {
                    repo: Some(line.repo.clone()),
                    name: line.name.clone(),
                    version: line.version.as_str().to_string(),
                })
                .collect(),
            outcome
                .removals
                .iter()
                .map(|removal| PkgVersion {
                    name: removal.name.clone(),
                    version: ShownText::new(removal.version.as_str()),
                })
                .collect(),
            outcome
                .replacements
                .iter()
                .map(|replacement| Replacement {
                    old: replacement.old.clone(),
                    new: replacement.new.clone(),
                })
                .collect(),
            proceed,
        )
    }

    /// The keyring install's plan: `archlinux-keyring` at the version the
    /// person consented to, with no repository (a file given to `-U` has
    /// none), and nothing removed or replaced.
    pub fn of_keyring(consent: &KeyringConsent) -> Self {
        Self::new(
            vec![PlannedPackage {
                repo: None,
                name: ARCH_KEYRING
                    .name
                    .parse()
                    .expect("a pinned package is a valid name"),
                version: consent.plan().offered().to_string(),
            }],
            Vec::new(),
            Vec::new(),
            PROCEED_INSTALL,
        )
    }

    /// The AUR install's plan (`docs/privileged-helper.md` section 9.7,
    /// step 9), from its `outcome` line as it was sent and hashed: each
    /// built file's package with no repository (a file given to `-U` has
    /// none), each repository line with its repository, and nothing removed
    /// or replaced, so the guard says no to every conflict and replacement
    /// question.
    pub fn of_aur(hashed: &HashedAurOutcome) -> Self {
        let installs = hashed
            .outcome()
            .plan
            .iter()
            .map(|line| match line {
                AurPlanLine::Repo(package) => PlannedPackage {
                    repo: Some(package.repo.clone()),
                    name: package.name.clone(),
                    version: package.version.clone(),
                },
                AurPlanLine::Built(package) => PlannedPackage {
                    repo: None,
                    name: package.name.clone(),
                    version: package.version.as_str().to_string(),
                },
            })
            .collect();
        Self::new(installs, Vec::new(), Vec::new(), PROCEED_INSTALL)
    }

    /// The AUR build's base commit's plan (`docs/privileged-helper.md`
    /// section 9.3): the base plan root printed itself, each line with its
    /// repository, and nothing removed or replaced. No person confirms it:
    /// the base tree is root's own, and the commit may install exactly what
    /// root's own plan of the same snapshot listed.
    pub fn of_base(plan: &[RootPlanLine]) -> Self {
        let installs = plan
            .iter()
            .map(|line| PlannedPackage {
                repo: Some(line.package.repo().clone()),
                name: line.package.name().clone(),
                version: line.version.clone(),
            })
            .collect();
        Self::new(installs, Vec::new(), Vec::new(), PROCEED_INSTALL)
    }

    /// A plan for a test of the guard itself.
    #[cfg(test)]
    pub(crate) fn for_tests(
        installs: Vec<PlannedPackage>,
        removals: Vec<PkgVersion>,
        replacements: Vec<Replacement>,
    ) -> Self {
        Self::new(installs, removals, replacements, PROCEED_INSTALL)
    }

    /// A removal plan for a test of the guard itself.
    #[cfg(test)]
    pub(crate) fn removal_for_tests(removals: Vec<PkgVersion>) -> Self {
        Self::new(Vec::new(), removals, Vec::new(), PROCEED_REMOVE)
    }

    /// Whether `stdout` ends with exactly this plan's package list, then
    /// only pacman's size totals: what the guard checks before it says yes,
    /// and what the helper checks on the download step's list (cut before
    /// its `Proceed with download?`).
    pub fn is_listed_in(&self, stdout: &[u8]) -> bool {
        listed::listed_plan(stdout, self)
    }
}

/// A line the guard writes to pacman's stdin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reply {
    Yes,
    No,
}

impl Reply {
    /// The exact bytes: `y\n` or `n\n`, never an empty line.
    pub fn bytes(self) -> &'static [u8] {
        match self {
            Self::Yes => b"y\n",
            Self::No => b"n\n",
        }
    }
}

/// What the helper does now: write `reply`, then close stdin if `close`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GuardAnswer {
    pub reply: Reply,
    pub close: bool,
}

/// Why the guard said no.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GuardRefusal {
    /// The list before the installation question is not the confirmed plan,
    /// or could not be read whole.
    PlanDiffers,
    /// A prompt the guard does not say yes to (display only).
    Question { line: ShownText },
    /// A prompt pacman went past without the guard's answer.
    Unanswered { line: ShownText },
    /// A line on stderr longer than the guard reads.
    LongLine,
    /// An unfinished stderr line with no new byte for the watchdog's whole
    /// delay: stdin was closed unanswered.
    Stalled { line: ShownText },
}

/// Where a run stands for the guard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GuardVerdict {
    /// No installation question yet (or never: a run with nothing to do, or
    /// one that failed before it).
    NotAsked,
    /// The plan was confirmed with `y`; stdin is closed.
    Confirmed,
    /// The guard said no and closed stdin.
    Refused(GuardRefusal),
}

/// The guard of one run. See the module documentation.
#[derive(Debug)]
pub struct CommitGuard {
    plan: GuardPlan,
    /// stdout so far, up to [`MAX_STREAM_BYTES`] (then `stdout_cut`).
    stdout: Vec<u8>,
    stdout_cut: bool,
    /// stderr's current line, after its last `\n`, up to
    /// [`MAX_STDERR_LINE_BYTES`].
    line: Vec<u8>,
    line_cut: bool,
    /// The current line's prompt was answered.
    line_answered: bool,
    /// Which confirmed replacements were already answered yes.
    replaced: Vec<bool>,
    verdict: GuardVerdict,
}

impl CommitGuard {
    pub fn new(plan: GuardPlan) -> Self {
        let replaced = vec![false; plan.replacements.len()];
        Self {
            plan,
            stdout: Vec::new(),
            stdout_cut: false,
            line: Vec::new(),
            line_cut: false,
            line_answered: false,
            replaced,
            verdict: GuardVerdict::NotAsked,
        }
    }

    pub fn verdict(&self) -> &GuardVerdict {
        &self.verdict
    }

    /// Whether stdin is closed: once it is, the guard answers nothing more.
    pub fn is_closed(&self) -> bool {
        self.verdict != GuardVerdict::NotAsked
    }

    /// Whether pacman may be waiting on stdin for something the guard did
    /// not answer: stdin still open and a stderr line with no `\n` yet,
    /// unanswered. Only then does the inactivity watchdog run (design,
    /// section 7, "Inactivity watchdog").
    pub fn waits_on_unanswered_line(&self) -> bool {
        !self.is_closed() && !self.line.is_empty() && !self.line_answered
    }

    /// The watchdog fired: stdin is closed with no answer (end of file
    /// answers no), and the run is refused as an unanswered line.
    pub fn time_out(&mut self) {
        if !self.is_closed() {
            let text = String::from_utf8_lossy(&self.line).into_owned();
            self.verdict = GuardVerdict::Refused(GuardRefusal::Stalled { line: shown(&text) });
        }
    }

    /// Bytes pacman wrote on stdout.
    pub fn stdout(&mut self, chunk: &[u8]) {
        let room = MAX_STREAM_BYTES.saturating_sub(self.stdout.len());
        self.stdout_cut |= chunk.len() > room;
        self.stdout
            .extend_from_slice(&chunk[..chunk.len().min(room)]);
    }

    /// Bytes pacman wrote on stderr, read after stdout was drained. The
    /// answer to write, when they end on a prompt the guard has not
    /// answered yet.
    pub fn stderr(&mut self, chunk: &[u8]) -> Option<GuardAnswer> {
        let mut answer = None;
        for &byte in chunk {
            if byte == b'\n' {
                if answer.is_none() {
                    answer = self.check_passed_prompt();
                }
                self.line.clear();
                self.line_cut = false;
                self.line_answered = false;
            } else if self.line.len() < MAX_STDERR_LINE_BYTES {
                self.line.push(byte);
            } else if !self.line_cut {
                // A prompt past the cut would never be seen, and pacman
                // would wait on stdin: say no now, and close.
                self.line_cut = true;
                if answer.is_none() && !self.is_closed() {
                    answer = Some(self.refuse(GuardRefusal::LongLine));
                }
            }
        }
        if answer.is_none() && !self.is_closed() && !self.line_answered {
            let text = String::from_utf8_lossy(&self.line).into_owned();
            match prompt_end(&text) {
                Some(end) if end == text.len() => {
                    self.line_answered = true;
                    answer = Some(self.decide(&text));
                }
                // More text after a prompt nobody answered.
                Some(_) => {
                    answer = Some(self.refuse(GuardRefusal::Unanswered { line: shown(&text) }))
                }
                None => {}
            }
        }
        answer
    }

    /// At the end of a stderr line: a prompt on it that the guard never
    /// answered means pacman went on without asking stdin.
    fn check_passed_prompt(&mut self) -> Option<GuardAnswer> {
        if self.is_closed() || self.line_answered {
            return None;
        }
        let text = String::from_utf8_lossy(&self.line).into_owned();
        (prompt_end(&text).is_some() || super::walk::is_prompt_like(&text))
            .then(|| self.refuse(GuardRefusal::Unanswered { line: shown(&text) }))
    }

    fn decide(&mut self, prompt: &str) -> GuardAnswer {
        if prompt == self.plan.proceed {
            return if self.stdout_cut || !listed::listed_plan(&self.stdout, &self.plan) {
                self.refuse(GuardRefusal::PlanDiffers)
            } else {
                self.verdict = GuardVerdict::Confirmed;
                GuardAnswer {
                    reply: Reply::Yes,
                    close: true,
                }
            };
        }
        let unanswered =
            self.plan
                .replacements
                .iter()
                .zip(&self.replaced)
                .position(|(planned, done)| {
                    !done
                        && prompt
                            == format!(":: Replace {} with {}? [Y/n] ", planned.old, planned.new)
                });
        if let Some(at) = unanswered {
            self.replaced[at] = true;
            return GuardAnswer {
                reply: Reply::Yes,
                close: false,
            };
        }
        self.refuse(GuardRefusal::Question {
            line: shown(prompt),
        })
    }

    fn refuse(&mut self, why: GuardRefusal) -> GuardAnswer {
        self.verdict = GuardVerdict::Refused(why);
        GuardAnswer {
            reply: Reply::No,
            close: true,
        }
    }
}

fn shown(text: &str) -> ShownText {
    ShownText::new(text.trim_end())
}

// Spelled out so the path holds wherever this file is included from.
#[path = "guard/listed.rs"]
mod listed;

#[cfg(test)]
mod tests;
