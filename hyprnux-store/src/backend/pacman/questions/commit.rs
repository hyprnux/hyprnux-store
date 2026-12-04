//! The commit run: `pacman --noprogressbar -Su --needed -- <targets>`
//! (design, section 3, commit), under the commit guard
//! ([`CommitGuard`](super::CommitGuard)).
//!
//! It is a full system upgrade with **no refresh**: before it, the root
//! helper installed its own download-step databases into
//! `/var/lib/pacman/sync`, so pacman resolves the plan that was confirmed.
//! The transcript opens with `:: Starting full system upgrade...` (a line no
//! construct matches, so it is skipped), and the questions are the ones its
//! own preparation raises against those same databases: a conflict, or a
//! question the download step could not show.
//!
//! **pacman really asks here.** The run has no `--noconfirm` and no
//! `--ask`, so every prompt is on **stderr**, followed by the answer pacman
//! read from the guard (see [`super::prompt`]); the lines a question prints
//! before its prompt (a provider menu, what cannot be upgraded) stay on
//! stdout. The guard says yes only to the confirmed plan and its confirmed
//! replacements, and no to everything else, then closes stdin, so a
//! question after that reads end of file (no). This parser puts each
//! stderr prompt back after the stdout lines it belongs to, then reads the
//! run as one transcript. A transcript in the older stdout layout (every
//! prompt on stdout, answered by pacman itself) still reads as before.
//!
//! By then the user has confirmed, so this outcome is a **report**, not a
//! gate (the guard was the gate): if pacman answered a question and went
//! on, that is shown ("pacman chose X") and the install stands. If it
//! stopped, the reason is a [`Refusal`]: what aborted the transaction (a
//! conflict, what cannot be upgraded, a damaged file), else the first
//! question the guard did not say yes to, else what the error lines say.
//! For the ones raised while pacman prepares or checks the transaction
//! ([`Refusal::leaves_system_unchanged`]) nothing was installed. A run
//! stopped only by a no to the installation question (the list was not the
//! plan) is a plain [`Refusal::Failed`]: the guard's own verdict says why.
//!
//! This is where a conflict appears for the first time (the download step
//! cannot see them): pacman asks `Remove X? [y/N]`, the guard answers no,
//! and the run ends at preparation with exit 1.
//!
//! **Only what comes before `:: Processing package changes...` is read as
//! pacman's own words.** That line starts the change to the system; after it
//! the stdout carries install scriptlet and hook output, unindented, written
//! by the packages themselves. Such a line could look like a conflict or a
//! prompt, so it is never read as a cause or as a choice, and a run that
//! fails after it is a plain [`Refusal::Failed`], which promises nothing.
//! (A pre-transaction hook of an installed package also prints before the
//! line; those are already on the machine, and at worst add a reported
//! [`Chosen::Unknown`].)
//!
//! **This report never proves a change.** pacman exits 0 too when it had
//! nothing to do, or when the guard refused its question; [`Ending`] only
//! says what the transcript shows. The guard's verdict and this report are
//! read together by [`commit_outcome`](super::commit_outcome): a refusal by
//! the guard wins over the exit code, and a change needs the guard's
//! confirmation and pacman's confirmation line (and, in the helper, a reread
//! of the local database).

use super::failure::{conflict_of, failed, from_failure, refusal_of};
use super::prompt::{is_selection, split_stderr, Answer, Item};
use super::refusal::{Chosen, Exit, OutputProblem, Refusal};
use super::scan::scan;
use super::shown::ShownText;
use super::walk::{
    corrupted_header, is_unresolvable_header, provider_header, walk, Event, Found, Walked,
};

/// The line pacman prints when it starts changing the system.
const COMMIT_STARTS: &str = ":: Processing package changes...";

/// The skip question after the list of what cannot be upgraded
/// (`ALPM_QUESTION_REMOVE_PKGS` in `src/pacman/callback.c`).
const SKIP_QUESTIONS: [&str; 2] = [
    ":: Do you want to skip the above package for this upgrade? [y/N] ",
    ":: Do you want to skip the above packages for this upgrade? [y/N] ",
];

/// What the commit run did about pacman's questions, read from its
/// transcript alone (see [`commit_outcome`](super::commit_outcome) for what
/// the run came to).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommitReport {
    /// pacman exited 0, which by itself proves no change ([`Ending`] says
    /// what the transcript shows). `chosen` lists the questions it answered
    /// itself.
    Done {
        chosen: Vec<Chosen>,
        /// Lines that matched nothing and were skipped (a count only).
        ignored_lines: usize,
        /// Set when the output had to be cut or cleaned to be read, or was
        /// not in a form this parser knows ([`OutputProblem::Unrecognised`]);
        /// the report is then incomplete.
        output_problem: Option<OutputProblem>,
        ending: Ending,
    },
    /// pacman stopped. Nothing is installed when
    /// [`Refusal::leaves_system_unchanged`].
    Aborted(Refusal),
}

/// How a run that exited 0 ended, as pacman's own lines show it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ending {
    /// The confirmation line: pacman asked the installation question on
    /// stderr and echoed the yes it read.
    Proceeded,
    /// ` there is nothing to do`, which pacman prints instead of the
    /// installation question: nothing changed.
    NothingToDo,
    /// Neither, or both: the question was answered no or not at all, was
    /// only on stdout (the older layout, whose answer is not shown), or the
    /// run showed neither line.
    Unconfirmed,
}

/// Reads the commit run's captured stdout, stderr and exit.
///
/// Plugs in where the planner receives the runner's final result, to build
/// the result screen (Advanced shows `chosen` and a refusal's detail).
pub fn parse_commit(stdout: &[u8], stderr: &[u8], exit: Exit) -> CommitReport {
    let out = scan(stdout);
    let err = scan(stderr);
    let started = out
        .lines
        .iter()
        .position(|line| line.trim() == COMMIT_STARTS);
    let (own, after) = out.lines.split_at(started.unwrap_or(out.lines.len()));
    let asked = merge(own, split_stderr(&err.lines));
    let walked = walk(&asked.lines);
    let answers = asked.answers_for(&walked.found);
    let errors = &asked.errors;

    if !exit.success() {
        // Past the point where the system started to change nothing can be
        // promised, whatever the lines after it say.
        return CommitReport::Aborted(if started.is_some() {
            failed(errors, exit)
        } else {
            abort_reason(&walked.found, &answers, errors, exit)
        });
    }
    let mut chosen = Vec::new();
    for (found, answer) in walked.found.iter().zip(&answers) {
        let said_yes = matches!(answer, None | Some(Answer::Yes));
        chosen.push(match &found.event {
            // The routine confirmation, and the facts printed around a
            // failure that did not happen.
            Event::ProceedDownload
            | Event::ProceedInstall
            | Event::Unsatisfied(_)
            | Event::Breaks(_)
            | Event::ConflictSummary { .. } => continue,
            // A question the guard did not say yes to, in a run that still
            // succeeded: nothing known to report but the line.
            _ if !said_yes => unknown(found),
            Event::Providers(menu) => match menu.default_option() {
                Some(picked) => Chosen::Provider {
                    for_: menu.for_.clone(),
                    picked: picked.name.clone(),
                    options: menu.options.iter().map(|o| o.name.clone()).collect(),
                },
                None => unknown(found),
            },
            Event::IgnoreInstall { package } => Chosen::IgnoredInstalled {
                package: package.clone(),
            },
            Event::Replace(replacement) => Chosen::Replaced(replacement.clone()),
            Event::KeyImport { key_id, uid } => Chosen::KeyImported {
                key_id: key_id.clone(),
                uid: uid.clone(),
            },
            Event::Conflict { .. }
            | Event::Unresolvable { .. }
            | Event::Corrupted { .. }
            | Event::Unknown => unknown(found),
        });
    }
    let output_problem = out
        .problems
        .first()
        .or_else(|| err.problems.first())
        .or_else(|| {
            // No confirmation and no "nothing to do": the chosen list may
            // be missing whatever a transcript in another language asked.
            (!walked.confirmed(&Event::ProceedInstall)).then_some(OutputProblem::Unrecognised)
        });
    CommitReport::Done {
        chosen,
        ignored_lines: walked.ignored_lines + after.len() + errors.len(),
        output_problem,
        ending: ending(&walked, &answers),
    }
}

/// What the lines of a run that exited 0 show: the installation question
/// answered yes, or the sentence pacman prints instead of it. One without
/// the other only; pacman never prints both.
fn ending(walked: &Walked, answers: &[Option<Answer>]) -> Ending {
    let mut asked = false;
    let mut proceeded = false;
    for (found, answer) in walked.found.iter().zip(answers) {
        if found.event == Event::ProceedInstall {
            asked = true;
            proceeded |= *answer == Some(Answer::Yes);
        }
    }
    match (proceeded, walked.nothing_to_do) {
        (true, false) => Ending::Proceeded,
        (false, true) if !asked => Ending::NothingToDo,
        _ => Ending::Unconfirmed,
    }
}

/// A commit transcript with its stderr prompts put back among the stdout
/// lines.
#[derive(Debug, Default)]
struct Merged {
    /// stdout up to the commit's start, with each prompt where pacman's own
    /// layout under `--noconfirm` has it.
    lines: Vec<String>,
    /// For each prompt put back: the line its event is found on (the
    /// prompt, or the header of its menu, list or corrupted file), and what
    /// pacman read.
    answers: Vec<(ShownText, Answer)>,
    /// stderr's lines that are no prompt (`error:`, `warning:`).
    errors: Vec<String>,
}

impl Merged {
    /// What pacman read for each event: `None` for a prompt that was on
    /// stdout (the older layout, answered by pacman itself). Matched in
    /// order, each answer once.
    fn answers_for(&self, found: &[Found]) -> Vec<Option<Answer>> {
        let mut used = vec![false; self.answers.len()];
        found
            .iter()
            .map(|found| {
                let at = self
                    .answers
                    .iter()
                    .zip(&used)
                    .position(|((line, _), used)| !used && *line == found.line)?;
                used[at] = true;
                Some(self.answers[at].1)
            })
            .collect()
    }
}

/// Puts each stderr prompt back after the stdout lines it belongs to: a
/// provider selection after the next menu, the skip question after the
/// next list of what cannot be upgraded; any other prompt (and the
/// corrupted file's header, which comes with its delete question) after
/// the rest. A selection pacman asks again after refusing its answer is
/// the same question and is left out; one with no menu left stays, and
/// reads as an unknown question.
fn merge(own: &[String], items: Vec<Item>) -> Merged {
    let mut merged = Merged {
        lines: own.to_vec(),
        ..Merged::default()
    };
    let mut tail: Vec<String> = Vec::new();
    // Where the next menu or list is looked for: past the ones used.
    let mut cursor = 0;
    let mut last_was_selection = false;
    let mut corrupted: Option<String> = None;
    for item in items {
        let (prompt, answer) = match item {
            Item::Line(line) => {
                if corrupted_header(&line).is_some() {
                    if let Some(earlier) = corrupted.replace(line.clone()) {
                        tail.push(earlier);
                    }
                }
                merged.errors.push(line);
                continue;
            }
            Item::Asked { prompt, answer } => (prompt, answer),
        };
        let selection = is_selection(&prompt);
        let block = if selection && prompt.starts_with("Enter a number (") {
            next_block(&merged.lines, cursor, |line| {
                provider_header(line).is_some()
            })
        } else if SKIP_QUESTIONS.contains(&prompt.as_str()) {
            next_block(&merged.lines, cursor, is_unresolvable_header)
        } else {
            None
        };
        match block {
            Some((header, end)) => {
                let key = ShownText::new(merged.lines[header].trim());
                merged
                    .lines
                    .splice(end..end, [String::new(), prompt.clone()]);
                merged.answers.push((key, answer));
                cursor = end + 2;
            }
            None if selection && last_was_selection => {}
            None => {
                let key = match corrupted.take() {
                    Some(header) if prompt.trim_end() == "Do you want to delete it? [Y/n]" => {
                        let key = ShownText::new(header.trim());
                        tail.push(header);
                        key
                    }
                    earlier => {
                        tail.extend(earlier);
                        ShownText::new(prompt.trim())
                    }
                };
                tail.push(prompt.clone());
                merged.answers.push((key, answer));
            }
        }
        last_was_selection = selection;
    }
    tail.extend(corrupted);
    merged.lines.extend(tail);
    merged
}

/// The next block at or after `from` whose first line is `is_header`: its
/// header's index, and where it ends (before the next blank line, or the
/// next line that is no part of a menu or list).
fn next_block(
    lines: &[String],
    from: usize,
    is_header: impl Fn(&str) -> bool,
) -> Option<(usize, usize)> {
    let header = from + lines.get(from..)?.iter().position(|line| is_header(line))?;
    let end = lines[header + 1..]
        .iter()
        .position(|line| !is_block_line(line))
        .map_or(lines.len(), |at| header + 1 + at);
    Some((header, end))
}

/// A line of a provider menu (`:: Repository R`, `   1) a  2) b`) or of
/// the list of what cannot be upgraded (indented names).
fn is_block_line(line: &str) -> bool {
    line.starts_with(":: Repository ") || (line.starts_with(' ') && !line.trim().is_empty())
}

fn unknown(found: &Found) -> Chosen {
    Chosen::Unknown {
        line: found.line.clone(),
    }
}

/// Why a run that stopped before the system changed stopped: the first
/// question that aborts a transaction (a conflict, what cannot be upgraded,
/// a damaged file), else the first question the guard did not say yes to,
/// else a question nobody knows, else what the error lines say.
fn abort_reason(
    found: &[Found],
    answers: &[Option<Answer>],
    errors: &[String],
    exit: Exit,
) -> Refusal {
    // The question before the line pacman prints after a refused conflict:
    // the question names the reason, and under the guard it is put back
    // after the stdout lines, the summary among them.
    let cause = found
        .iter()
        .find(|found| {
            matches!(
                found.event,
                Event::Conflict { .. } | Event::Unresolvable { .. } | Event::Corrupted { .. }
            )
        })
        .or_else(|| {
            found
                .iter()
                .find(|found| matches!(found.event, Event::ConflictSummary { .. }))
        });
    if let Some(cause) = cause {
        let refusal = match &cause.event {
            Event::ConflictSummary { .. } => conflict_of(&cause.event),
            _ => refusal_of(cause, found, errors),
        };
        if let Some(refusal) = refusal {
            return refusal;
        }
    }
    // The installation question is the guard's verdict on the list, not a
    // cause pacman can name.
    let declined = found.iter().zip(answers).find(|(found, answer)| {
        matches!(answer, Some(Answer::No | Answer::Unanswered))
            && !matches!(found.event, Event::ProceedInstall | Event::ProceedDownload)
    });
    if let Some((found_declined, _)) = declined {
        return refusal_of(found_declined, found, errors).unwrap_or_else(|| {
            Refusal::UnknownQuestion {
                line: found_declined.line.clone(),
            }
        });
    }
    if let Some(unknown) = found.iter().find(|found| found.event == Event::Unknown) {
        return Refusal::UnknownQuestion {
            line: unknown.line.clone(),
        };
    }
    from_failure(found, errors, exit)
}
