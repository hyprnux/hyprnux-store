//! The pin of a git source: the commit and tree the person confirmed,
//! without which no git source is built (section 9.4, MUST a).
//!
//! A [`GitPin`] names a repository by its URL, the full commit and that
//! commit's tree, as [`GitObjectId`]s: 40 hex digits in a SHA-1 repository,
//! 64 in a SHA-256 one, never abbreviated, both of one format. A recipe is
//! fully pinned when [`super::check_sources`] refuses nothing and each git
//! repository it fetches has exactly one pin, whose commit is the source's
//! own `#commit=` when there is one, and no pin is left over (a pin for a
//! source the recipe no longer has is a stale review).

use serde::{Deserialize, Serialize};

pub use crate::ident::{CommitId, GitObjectId, TreeHash};
use crate::url::{Url, UrlError, UrlRules};

use super::check_sources;
use super::source::{GitRef, SourceKind};
use super::Recipe;

/// Why a pin cannot be made.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum GitPinError {
    /// Not a public https URL (the source rules' own check).
    #[error("pin URL: {0}")]
    Url(UrlError),
    /// A SHA-1 commit with a SHA-256 tree, or the other way round.
    #[error("commit and tree of different object formats")]
    MixedFormats,
}

/// One git repository at the commit the person confirmed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "GitPinRecord", into = "GitPinRecord")]
pub struct GitPin {
    url: Url,
    commit: CommitId,
    tree: TreeHash,
}

impl GitPin {
    /// `url` is the source's, without `git+`, fragment or query; it must be
    /// a public https URL, and `commit` and `tree` of one object format.
    pub fn new(url: Url, commit: CommitId, tree: TreeHash) -> Result<Self, GitPinError> {
        UrlRules::PUBLIC.check(&url).map_err(GitPinError::Url)?;
        if !commit.id().same_format(&tree.id()) {
            return Err(GitPinError::MixedFormats);
        }
        Ok(Self { url, commit, tree })
    }

    pub fn url(&self) -> &Url {
        &self.url
    }

    pub fn commit(&self) -> CommitId {
        self.commit
    }

    pub fn tree(&self) -> TreeHash {
        self.tree
    }
}

/// A pin as stored with the review: the URL as text, read again through the
/// same grammar and public rules as a source.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct GitPinRecord {
    url: String,
    commit: CommitId,
    tree: TreeHash,
}

impl TryFrom<GitPinRecord> for GitPin {
    type Error = GitPinError;

    fn try_from(record: GitPinRecord) -> Result<Self, GitPinError> {
        let url = Url::parse(&record.url).map_err(GitPinError::Url)?;
        Self::new(url, record.commit, record.tree)
    }
}

impl From<GitPin> for GitPinRecord {
    fn from(pin: GitPin) -> Self {
        Self {
            url: pin.url.to_request_string(),
            commit: pin.commit,
            tree: pin.tree,
        }
    }
}

/// Why a recipe and its pins are not fully pinned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PinProblem {
    /// The recipe is refused: no pin makes it buildable.
    Refused,
    /// A git repository of the recipe with no pin.
    Missing(Url),
    /// The pin's commit is not the source's `#commit=`.
    CommitMismatch(Url),
    /// Two pins for one repository.
    Duplicate(Url),
    /// A pin for a repository the recipe does not fetch.
    Unused(Url),
}

/// Every reason `recipe` with `pins` is not fully pinned; empty when it is.
pub fn pin_problems(recipe: &Recipe, pins: &[GitPin]) -> Vec<PinProblem> {
    let verdict = check_sources(recipe);
    let mut problems = Vec::new();
    if verdict.is_refused() {
        problems.push(PinProblem::Refused);
    }
    for (index, pin) in pins.iter().enumerate() {
        if pins[..index].iter().any(|earlier| earlier.url == pin.url) {
            problems.push(PinProblem::Duplicate(pin.url.clone()));
        }
    }
    let mut used = vec![false; pins.len()];
    for source in verdict.needing_pins() {
        let SourceKind::Git { url, reference, .. } = &source.kind else {
            continue;
        };
        let Some(index) = pins.iter().position(|pin| pin.url == *url) else {
            if !problems.contains(&PinProblem::Missing(url.clone())) {
                problems.push(PinProblem::Missing(url.clone()));
            }
            continue;
        };
        used[index] = true;
        if let GitRef::Commit(commit) = reference {
            if pins[index].commit.id() != *commit {
                problems.push(PinProblem::CommitMismatch(url.clone()));
            }
        }
    }
    for (pin, used) in pins.iter().zip(used) {
        let duplicate = problems.contains(&PinProblem::Duplicate(pin.url.clone()));
        if !used && !duplicate {
            problems.push(PinProblem::Unused(pin.url.clone()));
        }
    }
    problems
}

/// Whether `recipe` may be built with `pins`: nothing refused, every git
/// repository pinned once and agreeing, no pin left over.
pub fn is_fully_pinned(recipe: &Recipe, pins: &[GitPin]) -> bool {
    pin_problems(recipe, pins).is_empty()
}
