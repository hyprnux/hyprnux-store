//! The fetch contract: for each source, what a fetcher must verify before
//! it hands anything to makepkg (section 9.4 steps 3 and 6, MUST a).
//!
//! [`fetch_checks`] turns a recipe that passed every rule, with its pins,
//! into one [`FetchCheck`] per [`BUILD_ARCH`](super::BUILD_ARCH) source, in
//! makepkg's order:
//!
//! - a download: its public https URL, the [`SourceFileName`] it lands
//!   under in `SRCDEST`, and every content sum of the recipe (sha256,
//!   sha512, b2; at least one), each of which must match;
//! - a git source: its https URL, its folder, the ref to fetch, and the
//!   pinned commit and tree the checked-out ref must resolve to;
//! - a file of the recipe: nothing is fetched; its bytes are those the
//!   review hashed, which the recipe copy checks.
//!
//! A source with no check a fetcher can verify (no content sum, no pin, no
//! usable name) is never in the list: the whole recipe is refused. URLs
//! stay typed [`Url`]s, for an argv, never a shell.

use crate::ident::{SourceFileName, SourceSum};
use crate::url::Url;

use super::pin::{pin_problems, CommitId, GitPin, PinProblem, TreeHash};
use super::policy::check_sources;
use super::source::{GitRef, Source, SourceKind};
use super::Recipe;

/// The content sums of one download, never empty.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContentSums(Vec<SourceSum>);

impl ContentSums {
    fn of(source: &Source) -> Option<Self> {
        let sums: Vec<SourceSum> = source
            .sums
            .iter()
            .filter_map(|sum| sum.content_sum())
            .collect();
        (!sums.is_empty()).then_some(Self(sums))
    }

    /// Each must match the downloaded bytes.
    pub fn iter(&self) -> impl Iterator<Item = &SourceSum> {
        self.0.iter()
    }
}

/// What a fetcher must verify for one source before makepkg gets it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchCheck {
    /// A file of the reviewed recipe: nothing to fetch.
    RecipeFile { file: SourceFileName },
    /// Downloaded from `url` into `SRCDEST/<file>`; every sum must match.
    Download {
        url: Url,
        file: SourceFileName,
        sums: ContentSums,
    },
    /// Cloned from `url` into `SRCDEST/<folder>` at `reference`, which must
    /// resolve to `commit`, whose tree must be `tree`.
    Git {
        url: Url,
        folder: SourceFileName,
        reference: GitRef,
        commit: CommitId,
        tree: TreeHash,
    },
}

/// The checks of every source of `recipe` with `pins`, or why there are
/// none: the recipe's pin problems ([`PinProblem::Refused`] for a recipe
/// the rules refuse or a source with no verifiable check).
pub fn fetch_checks(recipe: &Recipe, pins: &[GitPin]) -> Result<Vec<FetchCheck>, Vec<PinProblem>> {
    let problems = pin_problems(recipe, pins);
    if !problems.is_empty() {
        return Err(problems);
    }
    check_sources(recipe)
        .sources
        .iter()
        .map(|verdict| check_of(&verdict.source, pins))
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| vec![PinProblem::Refused])
}

fn check_of(source: &Source, pins: &[GitPin]) -> Option<FetchCheck> {
    let name = source.name.clone()?;
    Some(match &source.kind {
        SourceKind::Local(_) => FetchCheck::RecipeFile { file: name },
        SourceKind::Https(url) => FetchCheck::Download {
            url: url.clone(),
            file: name,
            sums: ContentSums::of(source)?,
        },
        SourceKind::Git {
            url,
            reference,
            signed: false,
        } => {
            let pin = pins.iter().find(|pin| pin.url() == url)?;
            FetchCheck::Git {
                url: url.clone(),
                folder: name,
                reference: reference.clone(),
                commit: pin.commit(),
                tree: pin.tree(),
            }
        }
        SourceKind::Git { signed: true, .. } | SourceKind::Unsupported(_) => return None,
    })
}
