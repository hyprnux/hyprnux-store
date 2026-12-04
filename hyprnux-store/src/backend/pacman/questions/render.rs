//! The words for a refusal and for what pacman chose.
//!
//! Basic gets one plain sentence per refusal (no "package", "repository",
//! "dependency", "terminal", "shell" or "PGP"; a test holds that for both
//! languages). Advanced gets the facts. The UI shows what comes back;
//! nothing here decides layout.

use std::fmt::Display;

use super::refusal::{Chosen, Exit, IgnoredBy, OutputProblem, Refusal, Replacement};
use super::shown::ShownText;
use super::skipped::IgnoredReplaced;
use crate::backend::pacman::PlanParseError;
use crate::backend::transaction::{ChangeAction, Transaction};
use crate::i18n::{keys, I18n, Key};
use crate::ident::PackageName;

/// Most entries listed in one detail before `…`.
const MAX_LISTED: usize = 40;

/// Which pacman run raised the refusal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    /// The preview, before anything ran as root: the early conflict check
    /// reads the databases and refuses on a sure conflict. Nothing can have
    /// been installed, so no reassurance is needed.
    Preview,
    /// The download step (or the print plan): nothing can have been
    /// installed yet, so no reassurance is needed.
    Download,
    /// The commit run, late: the screen says what became of the system.
    Commit,
}

/// A refusal as text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefusalText {
    /// One plain sentence, for Basic.
    pub basic: String,
    /// The facts, for Advanced.
    pub detail: String,
    /// "Nothing was installed.", with "What was downloaded is kept for next
    /// time." unless pacman deleted a file, when the commit run stopped
    /// before changing anything. Shown in Basic too, so no jargon.
    pub reassurance: Option<String>,
    /// Advanced only: for a conflict the commit run raised. Root had
    /// already installed the validated package lists when pacman stopped,
    /// so one install now, before the system is updated, would be a
    /// partial upgrade. Not raised by the early check, which stops before
    /// any list is installed. No refusal carries a command: the store never
    /// offers one as the fix.
    pub advice: Option<String>,
}

impl Refusal {
    /// The refusal as text.
    pub fn text(&self, i18n: &I18n, stage: Stage) -> RefusalText {
        let (basic, detail) = self.keys();
        let reassurance = (stage == Stage::Commit && self.leaves_system_unchanged()).then(|| {
            // A corrupted file is not one to keep: the guard never lets
            // pacman delete it (end of file answers no), but it fails its
            // check again, so the downloads are not all good for next time.
            i18n.t(match self {
                Refusal::Corrupted { .. } => keys::PLAN_REFUSED_NOTHING_INSTALLED,
                _ => keys::PLAN_REFUSED_NOTHING_INSTALLED_KEPT,
            })
        });
        let advice = (stage == Stage::Commit && matches!(self, Refusal::Conflict { .. }))
            .then(|| i18n.t(keys::PLAN_REFUSED_ADVANCED_LISTS_REFRESHED));
        RefusalText {
            basic: i18n.t(basic),
            detail: fill(i18n, detail, &self.vars(i18n)),
            reassurance,
            advice,
        }
    }

    fn keys(&self) -> (Key, Key) {
        match self {
            Refusal::Providers { .. } => (
                keys::PLAN_REFUSED_PROVIDERS_BASIC,
                keys::PLAN_REFUSED_PROVIDERS_DETAIL,
            ),
            Refusal::Conflict { .. } => (
                keys::PLAN_REFUSED_CONFLICT_BASIC,
                keys::PLAN_REFUSED_CONFLICT_DETAIL,
            ),
            Refusal::Unresolvable { .. } => (
                keys::PLAN_REFUSED_UNRESOLVABLE_BASIC,
                keys::PLAN_REFUSED_UNRESOLVABLE_DETAIL,
            ),
            Refusal::Needed { .. } => (
                keys::PLAN_REFUSED_NEEDED_BASIC,
                keys::PLAN_REFUSED_NEEDED_DETAIL,
            ),
            Refusal::Corrupted { .. } => (
                keys::PLAN_REFUSED_CORRUPTED_BASIC,
                keys::PLAN_REFUSED_CORRUPTED_DETAIL,
            ),
            Refusal::KeyImport { .. } => (
                keys::PLAN_REFUSED_KEY_IMPORT_BASIC,
                keys::PLAN_REFUSED_KEY_IMPORT_DETAIL,
            ),
            Refusal::Ignored { .. } => (
                keys::PLAN_REFUSED_IGNORED_BASIC,
                keys::PLAN_REFUSED_IGNORED_DETAIL,
            ),
            Refusal::NotFound { .. } => (
                keys::PLAN_REFUSED_NOT_FOUND_BASIC,
                keys::PLAN_REFUSED_NOT_FOUND_DETAIL,
            ),
            Refusal::UnknownRepo { .. } => (
                keys::PLAN_REFUSED_UNKNOWN_REPO_BASIC,
                keys::PLAN_REFUSED_UNKNOWN_REPO_DETAIL,
            ),
            Refusal::UnknownQuestion { .. } => (
                keys::PLAN_REFUSED_UNKNOWN_QUESTION_BASIC,
                keys::PLAN_REFUSED_UNKNOWN_QUESTION_DETAIL,
            ),
            Refusal::Unreadable(_) => (
                keys::PLAN_REFUSED_UNREADABLE_BASIC,
                keys::PLAN_REFUSED_UNREADABLE_DETAIL,
            ),
            Refusal::Failed {
                exit: Exit::Signal, ..
            } => (
                keys::PLAN_REFUSED_FAILED_BASIC,
                keys::PLAN_REFUSED_ADVANCED_FAILED_SIGNAL,
            ),
            Refusal::Failed { .. } => (
                keys::PLAN_REFUSED_FAILED_BASIC,
                keys::PLAN_REFUSED_FAILED_DETAIL,
            ),
        }
    }

    /// The `{{variables}}` of the detail string.
    fn vars(&self, i18n: &I18n) -> Vec<(&'static str, String)> {
        match self {
            Refusal::Providers {
                for_,
                options,
                default,
            } => vec![
                ("what", for_.to_string()),
                (
                    "options",
                    list(options.iter().map(|option| &option.name), ", "),
                ),
                ("default", default.to_string()),
            ],
            Refusal::Conflict { a, b, reason } => vec![
                ("a", format!("{}-{}", a.name, a.version)),
                ("b", format!("{}-{}", b.name, b.version)),
                (
                    "reason",
                    reason
                        .as_ref()
                        .map(|reason| format!(" ({reason})"))
                        .unwrap_or_default(),
                ),
            ],
            Refusal::Unresolvable { packages, missing } => {
                let missing = if missing.is_empty() {
                    list(packages, ", ")
                } else {
                    let entries: Vec<String> = missing
                        .iter()
                        .map(|dep| {
                            fill(
                                i18n,
                                keys::PLAN_REFUSED_ADVANCED_NEEDED_BY,
                                &[
                                    ("dependency", dep.dependency.to_string()),
                                    ("package", dep.required_by.to_string()),
                                ],
                            )
                        })
                        .collect();
                    list(&entries, ", ")
                };
                vec![("missing", missing)]
            }
            Refusal::Needed { breaks } => {
                let entries: Vec<String> = breaks
                    .iter()
                    .map(|broken| {
                        fill(
                            i18n,
                            keys::PLAN_REFUSED_ADVANCED_BREAKS,
                            &[
                                ("package", broken.required_by.to_string()),
                                ("dependency", broken.dependency.to_string()),
                                ("removing", broken.removing.to_string()),
                            ],
                        )
                    })
                    .collect();
                vec![("breaks", list(&entries, ", "))]
            }
            Refusal::Corrupted { file, reason } => {
                vec![("file", file.to_string()), ("reason", reason.to_string())]
            }
            Refusal::KeyImport { key_id, uid } => vec![
                ("key", key_id.to_string()),
                ("uid", uid_suffix(uid.as_ref())),
            ],
            Refusal::Ignored { targets } => {
                let entries: Vec<String> = targets
                    .iter()
                    .map(|target| match &target.by {
                        Some(IgnoredBy::Package(pattern)) => {
                            format!("{} ({pattern})", target.package)
                        }
                        Some(IgnoredBy::Group(group)) => format!("{} ({group})", target.package),
                        None => target.package.to_string(),
                    })
                    .collect();
                vec![("packages", list(&entries, ", "))]
            }
            Refusal::NotFound { target } => vec![("target", target.to_string())],
            Refusal::UnknownRepo { repo } => vec![("repo", repo.to_string())],
            Refusal::UnknownQuestion { line } => vec![("line", line.to_string())],
            Refusal::Unreadable(problem) => vec![("problem", problem_text(i18n, problem))],
            Refusal::Failed { errors, exit } => {
                let errors = if errors.is_empty() {
                    i18n.t(keys::PLAN_REFUSED_ADVANCED_NO_MESSAGE)
                } else {
                    list(errors, "; ")
                };
                match exit {
                    Exit::Code(code) => vec![("exit", code.to_string()), ("errors", errors)],
                    Exit::Signal => vec![("errors", errors)],
                }
            }
        }
    }
}

impl Chosen {
    /// One Advanced line: "pacman chose X".
    pub fn text(&self, i18n: &I18n) -> String {
        match self {
            Chosen::Provider {
                for_,
                picked,
                options,
            } => fill(
                i18n,
                keys::PLAN_ADVANCED_CHOSEN_PROVIDER,
                &[
                    ("picked", picked.to_string()),
                    ("what", for_.to_string()),
                    ("options", list(options, ", ")),
                ],
            ),
            Chosen::IgnoredInstalled { package } => fill(
                i18n,
                keys::PLAN_ADVANCED_CHOSEN_IGNORED,
                &[("package", package.to_string())],
            ),
            Chosen::Replaced(replacement) => fill(
                i18n,
                keys::PLAN_ADVANCED_CHOSEN_REPLACED,
                &[
                    ("old", replacement.old.to_string()),
                    ("new", replacement.new.to_string()),
                ],
            ),
            Chosen::KeyImported { key_id, uid } => fill(
                i18n,
                keys::PLAN_ADVANCED_CHOSEN_KEY,
                &[
                    ("key", key_id.to_string()),
                    ("uid", uid_suffix(uid.as_ref())),
                ],
            ),
            Chosen::Unknown { line } => fill(
                i18n,
                keys::PLAN_ADVANCED_CHOSEN_UNKNOWN,
                &[("line", line.to_string())],
            ),
        }
    }
}

impl IgnoredReplaced {
    /// The Advanced sentence shown with the plan: "X is ignored in your
    /// settings: Y takes its place." pacman's own warning follows it,
    /// verbatim, as [`warning`](Self::warning).
    pub fn text(&self, i18n: &I18n) -> String {
        fill(
            i18n,
            keys::PLAN_ADVANCED_IGNORED_REPLACED,
            &[
                ("ignored", self.ignored.to_string()),
                ("provider", self.provider.to_string()),
            ],
        )
    }
}

impl Replacement {
    /// "X will be replaced by Y", shown with the plan in Basic (a
    /// replacement is surfaced, not refused): the new app's name alone, not
    /// the repository it comes from.
    pub fn text(&self, i18n: &I18n) -> String {
        self.fill_text(i18n, self.new.name().to_string())
    }

    /// The same for Advanced: "X will be replaced by repo/Y".
    pub fn detail(&self, i18n: &I18n) -> String {
        self.fill_text(i18n, self.new.to_string())
    }

    fn fill_text(&self, i18n: &I18n, new: String) -> String {
        fill(
            i18n,
            keys::PLAN_REPLACES,
            &[("old", self.old.to_string()), ("new", new)],
        )
    }
}

/// "These will be removed: X, Y", shown with the plan in Basic: what a
/// replacement or a conflict takes away, in the plan's order, each name
/// once. `None` when nothing goes.
pub fn removals_text(i18n: &I18n, plan: &Transaction) -> Option<String> {
    let mut names: Vec<&PackageName> = Vec::new();
    let removed = plan
        .changes()
        .iter()
        .filter(|change| matches!(change.action, ChangeAction::Remove { .. }))
        .map(|change| &change.name);
    let replaced = plan
        .replacements()
        .iter()
        .map(|replacement| &replacement.old);
    for name in removed.chain(replaced) {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    if names.is_empty() {
        return None;
    }
    Some(fill(
        i18n,
        keys::PLAN_REMOVES,
        &[("names", list(names, ", "))],
    ))
}

fn uid_suffix(uid: Option<&ShownText>) -> String {
    uid.map(|uid| format!(" ({uid})")).unwrap_or_default()
}

fn problem_text(i18n: &I18n, problem: &OutputProblem) -> String {
    match problem {
        OutputProblem::TooManyBytes => i18n.t(keys::PLAN_REFUSED_ADVANCED_PROBLEM_TOO_MANY_BYTES),
        OutputProblem::TooManyLines => i18n.t(keys::PLAN_REFUSED_ADVANCED_PROBLEM_TOO_MANY_LINES),
        OutputProblem::LongLine => i18n.t(keys::PLAN_REFUSED_ADVANCED_PROBLEM_LONG_LINE),
        OutputProblem::ControlBytes => i18n.t(keys::PLAN_REFUSED_ADVANCED_PROBLEM_CONTROL_BYTES),
        OutputProblem::Unrecognised => i18n.t(keys::PLAN_REFUSED_ADVANCED_PROBLEM_UNRECOGNISED),
        OutputProblem::BadPlan(why) => {
            let line = match why {
                PlanParseError::BadLine(line) | PlanParseError::BadPackage(line, _) => *line,
            };
            fill(
                i18n,
                keys::PLAN_REFUSED_ADVANCED_PROBLEM_BAD_PLAN,
                &[("line", line.to_string())],
            )
        }
    }
}

/// `key` with its `{{variables}}` filled.
fn fill(i18n: &I18n, key: Key, vars: &[(&str, String)]) -> String {
    let borrowed: Vec<(&str, &str)> = vars.iter().map(|(k, v)| (*k, v.as_str())).collect();
    i18n.t_with(key, &borrowed)
}

/// At most [`MAX_LISTED`] items joined, then `…`.
fn list<T: Display>(items: impl IntoIterator<Item = T>, separator: &str) -> String {
    let mut out = String::new();
    let mut items = items.into_iter();
    for (index, item) in items.by_ref().take(MAX_LISTED).enumerate() {
        if index > 0 {
            out.push_str(separator);
        }
        out.push_str(&item.to_string());
    }
    if items.next().is_some() {
        out.push_str(separator);
        out.push('\u{2026}');
    }
    out
}
