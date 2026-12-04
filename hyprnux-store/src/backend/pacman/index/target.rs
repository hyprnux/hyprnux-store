//! Why an install target names the package alone (the type itself is in
//! `install_target.rs`).

use crate::backend::pacman::conf::RepoOrderError;
use crate::i18n::{keys, I18n};
use crate::ident::RepoName;

/// Why a target names the package alone, for Advanced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnpinnedReason {
    /// The order of the repositories is unknown.
    Order(RepoOrderError),
    /// This repository comes before the package's in the order and its list
    /// could not be read: it may list the package too.
    UnreadBefore(RepoName),
    /// This repository comes before the package's and was read with entries
    /// skipped: one of them may list the package.
    PartialBefore(RepoName),
    /// What the index holds may be out of date: the last rebuild failed,
    /// pacman was changing the lists while it was built, or the files are
    /// not the ones it was read from.
    StaleIndex,
}

impl UnpinnedReason {
    pub fn text(&self, i18n: &I18n) -> String {
        match self {
            Self::Order(why) => i18n.t_with(
                keys::SOURCES_ADVANCED_REPO_ORDER_UNPINNED_ORDER,
                &[("why", &why.text(i18n))],
            ),
            Self::UnreadBefore(repo) => i18n.t_with(
                keys::SOURCES_ADVANCED_REPO_ORDER_UNPINNED_UNREAD_BEFORE,
                &[("repo", repo.as_str())],
            ),
            Self::PartialBefore(repo) => i18n.t_with(
                keys::SOURCES_ADVANCED_REPO_ORDER_UNPINNED_PARTIAL_BEFORE,
                &[("repo", repo.as_str())],
            ),
            Self::StaleIndex => i18n.t(keys::SOURCES_ADVANCED_REPO_ORDER_UNPINNED_STALE),
        }
    }
}
