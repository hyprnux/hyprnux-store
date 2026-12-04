//! An AUR recipe, read and judged before any of it runs
//! (`docs/privileged-helper.md` section 9).
//!
//! Parsing and policy only: no process, no network, no file, no privilege.
//! Every input is untrusted text from the AUR (a snapshot's `.SRCINFO`) or
//! from recipe code (`makepkg --printsrcinfo` in the sandbox); nothing of it
//! is ever interpreted, only parsed into types and held to rules.
//!
//! - [`srcinfo`]: the bounded `.SRCINFO` reader ([`Srcinfo`]).
//! - [`source`]: one source entry as a typed [`Source`] with its checksums.
//! - [`sum`]: the checksums, one fixed-length newtype per algorithm.
//! - [`policy`]: [`check_sources`], the rules a recipe's sources must meet,
//!   [`check_evaluation`] (`sources_mismatch`), and the typed refusals with
//!   their Basic and Advanced strings.
//! - [`deps`]: the AUR dependency plan, depth 2 at most, fail-closed.
//! - [`pin`]: the confirmed commit and tree of each git source
//!   ([`GitPin`]).
//! - [`fetch`]: [`fetch_checks`], what a fetcher verifies per source before
//!   makepkg gets it.
//! - [`fetchers`]: the toolchains with their own downloader a recipe needs
//!   (MUST d).
//!
//! The recipe's names ([`AurBase`], [`RecipeFileName`], [`SourceFileName`])
//! live in `crate::ident` with the other validated names, shared with the
//! root helper.

pub mod deps;
pub mod fetch;
pub mod fetchers;
pub mod pin;
pub mod policy;
pub mod source;
pub mod srcinfo;
pub mod sum;

#[cfg(test)]
mod tests;

use std::collections::BTreeSet;

// The layer's API for the build verb; not all of it has a caller yet.
#[allow(unused_imports)]
pub use crate::ident::{AurBase, RecipeFileName, SourceFileName};
#[allow(unused_imports)]
pub use deps::{plan, AurRecipes, DepPlan, PlanError, PlanNode, RepoDeps};
#[allow(unused_imports)]
pub use fetch::{fetch_checks, ContentSums, FetchCheck};
#[allow(unused_imports)]
pub use fetchers::{fetchers, Fetcher};
#[allow(unused_imports)]
pub use pin::{
    is_fully_pinned, pin_problems, CommitId, GitObjectId, GitPin, GitPinError, PinProblem, TreeHash,
};
#[allow(unused_imports)]
pub use policy::{
    check_evaluation, check_sources, Decision, RecipeRefusal, Refusal, SourceVerdict, Verdict,
};
#[allow(unused_imports)]
pub use source::{GitRef, Source, SourceKind, Unsupported};
#[allow(unused_imports)]
pub use srcinfo::{Arch, Srcinfo, SrcinfoError};
#[allow(unused_imports)]
pub use sum::{Checksum, Digest, SumAlgo};

/// The only architecture the store builds for.
pub const BUILD_ARCH: &str = "x86_64";

/// A reviewed recipe: its `.SRCINFO`, read, and the names of the files its
/// snapshot holds (the `PKGBUILD`, patches, `.install`...), which are the
/// only local files a source may name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recipe {
    srcinfo: Srcinfo,
    files: BTreeSet<RecipeFileName>,
}

impl Recipe {
    pub fn new(srcinfo: Srcinfo, files: impl IntoIterator<Item = RecipeFileName>) -> Self {
        Self {
            srcinfo,
            files: files.into_iter().collect(),
        }
    }

    pub fn srcinfo(&self) -> &Srcinfo {
        &self.srcinfo
    }

    /// Whether the reviewed snapshot holds a file of that name.
    pub fn has_file(&self, name: &RecipeFileName) -> bool {
        self.files.contains(name)
    }
}
