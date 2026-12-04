//! The Advanced sentences of [`conf`](super::conf)'s errors. The app's
//! alone: the root helper reads the same dump with no text to show.

use super::conf::{RepoDumpError, RepoOrderError, MAX_LISTED_REPOS};
use super::questions::ShownText;
use crate::i18n::{keys, I18n};
use crate::process::ExitKind;

impl RepoDumpError {
    /// The sentence for Advanced.
    pub fn text(&self, i18n: &I18n) -> String {
        let line = |number: &usize| number.to_string();
        match self {
            Self::NotUtf8 => i18n.t(keys::SOURCES_ADVANCED_REPO_ORDER_DUMP_NOT_UTF8),
            Self::NoFinalNewline => i18n.t(keys::SOURCES_ADVANCED_REPO_ORDER_DUMP_NO_FINAL_NEWLINE),
            Self::NoOptions => i18n.t(keys::SOURCES_ADVANCED_REPO_ORDER_DUMP_NO_OPTIONS),
            Self::EmptyLine(number) => i18n.t_with(
                keys::SOURCES_ADVANCED_REPO_ORDER_DUMP_EMPTY_LINE,
                &[("line", &line(number))],
            ),
            Self::Control(number) => i18n.t_with(
                keys::SOURCES_ADVANCED_REPO_ORDER_DUMP_CONTROL,
                &[("line", &line(number))],
            ),
            Self::BadLine(number) => i18n.t_with(
                keys::SOURCES_ADVANCED_REPO_ORDER_DUMP_BAD_LINE,
                &[("line", &line(number))],
            ),
            Self::BadName(number, _) => i18n.t_with(
                keys::SOURCES_ADVANCED_REPO_ORDER_DUMP_BAD_NAME,
                &[("line", &line(number))],
            ),
            Self::Duplicate(number, repo) => i18n.t_with(
                keys::SOURCES_ADVANCED_REPO_ORDER_DUMP_DUPLICATE,
                &[("line", &line(number)), ("repo", repo.as_str())],
            ),
            Self::BadUsage(number, repo) => i18n.t_with(
                keys::SOURCES_ADVANCED_REPO_ORDER_DUMP_BAD_USAGE,
                &[("line", &line(number)), ("repo", repo.as_str())],
            ),
            Self::TooMany => i18n.t_with(
                keys::SOURCES_ADVANCED_REPO_ORDER_DUMP_OVER_LIMIT,
                &[("max", &MAX_LISTED_REPOS.to_string())],
            ),
        }
    }
}

impl RepoOrderError {
    /// The sentence for Advanced: what went wrong, and that the order is
    /// unknown.
    pub fn text(&self, i18n: &I18n) -> String {
        match self {
            Self::ProgramMissing => i18n.t(keys::SOURCES_ADVANCED_REPO_ORDER_PROGRAM_MISSING),
            Self::Refused => i18n.t(keys::SOURCES_ADVANCED_REPO_ORDER_REFUSED),
            Self::TimedOut => i18n.t(keys::SOURCES_ADVANCED_REPO_ORDER_TIMED_OUT),
            Self::TooLarge => i18n.t(keys::SOURCES_ADVANCED_REPO_ORDER_TOO_LARGE),
            Self::Spawn(kind) => i18n.t_with(
                keys::SOURCES_ADVANCED_REPO_ORDER_SPAWN,
                &[("why", &kind.to_string())],
            ),
            Self::Io(kind) => i18n.t_with(
                keys::SOURCES_ADVANCED_REPO_ORDER_IO,
                &[("why", &kind.to_string())],
            ),
            Self::Failed { status, stderr } => {
                let message = stderr
                    .as_ref()
                    .map(ShownText::to_string)
                    .unwrap_or_else(|| i18n.t(keys::PLAN_REFUSED_ADVANCED_NO_MESSAGE));
                match status {
                    ExitKind::Code(code) => i18n.t_with(
                        keys::SOURCES_ADVANCED_REPO_ORDER_FAILED_EXIT,
                        &[("code", &code.to_string()), ("message", &message)],
                    ),
                    ExitKind::Signal(signal) => i18n.t_with(
                        keys::SOURCES_ADVANCED_REPO_ORDER_FAILED_SIGNAL,
                        &[("signal", &signal.to_string()), ("message", &message)],
                    ),
                }
            }
            Self::Unexpected(why) => i18n.t_with(
                keys::SOURCES_ADVANCED_REPO_ORDER_UNEXPECTED,
                &[("why", &why.text(i18n))],
            ),
        }
    }
}
