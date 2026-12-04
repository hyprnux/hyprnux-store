//! The build's record, `built/<id>/build.json` (`docs/privileged-helper.md`
//! sections 9.3 and 9.7): what the build verb wrote, as root, beside the
//! packages it exported. `install_aur` reads it again from the output
//! folder it checked, with `deny_unknown_fields`, every value parsed by its
//! own type and every list bounded by the protocol's caps: it is what binds
//! a built file to its node, its reviewed recipe files and the caller.
//!
//! The build writes it; this module only reads it (and the tests write
//! one). Every digest is a [`Sha256Hex`].

use serde::{Deserialize, Serialize};

use super::protocol::{Bounded, EXPORT_FILES_MAX, MAX_NODES, PKGNAMES_MAX, RECIPE_FILES_MAX};
use crate::ident::{
    AurBase, PackageFileName, PackageName, PackageVersion, RecipeFileName, Sha256Hex,
};

/// The record's file name in the output folder.
pub const RECORD_FILE: &str = "build.json";
/// The most bytes of a record.
pub const RECORD_MAX_BYTES: u64 = 256 * 1024;
/// How long a build's output may wait for its install (section 9.7): one
/// day, in seconds.
pub const OUTPUT_MAX_AGE_SECS: u64 = 24 * 60 * 60;

/// One reviewed recipe file: its name and sha256, as the build checked them
/// against the review.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecordRecipeFile {
    pub name: RecipeFileName,
    pub sha256: Sha256Hex,
}

/// One exported package: its file in the output folder, the package name
/// it is for, its sha256 and size, and the recipe file the reviewed
/// `.SRCINFO`'s `install` names for it (`null`: none), which its
/// `.INSTALL` must be exactly.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecordPackage {
    pub file: PackageFileName,
    pub name: PackageName,
    pub sha256: Sha256Hex,
    pub size: u64,
    /// Required, `null` included: a missing field refuses.
    #[serde(deserialize_with = "Option::deserialize")]
    pub install: Option<RecipeFileName>,
}

/// One built node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecordNode {
    pub base: AurBase,
    pub version: PackageVersion,
    pub pkgnames: Bounded<PackageName, 1, PKGNAMES_MAX>,
    /// Whether the node was built with the network (the review's tick).
    pub network: bool,
    pub recipe: Bounded<RecordRecipeFile, 1, RECIPE_FILES_MAX>,
    pub packages: Bounded<RecordPackage, 0, EXPORT_FILES_MAX>,
}

/// The whole record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuildRecord {
    /// The uid of the person the build was for.
    pub uid: u32,
    /// When the build ended, in seconds since the epoch.
    pub time: u64,
    pub nodes: Bounded<RecordNode, 1, MAX_NODES>,
}

/// Not a record install_aur reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum RecordError {
    #[error("the record is larger than {RECORD_MAX_BYTES} bytes")]
    TooLarge,
    #[error("the record does not read")]
    Unreadable,
    /// A file or a package name twice, or a package of a name its node
    /// does not build.
    #[error("the record names a file twice or a package its node does not build")]
    Inconsistent,
}

impl BuildRecord {
    /// Reads a whole record: at most [`RECORD_MAX_BYTES`], one closed JSON
    /// object. A file or a package name twice, in any nodes, or a package
    /// its node's `pkgnames` do not list, refuses.
    pub fn parse(bytes: &[u8]) -> Result<Self, RecordError> {
        if bytes.len() as u64 > RECORD_MAX_BYTES {
            return Err(RecordError::TooLarge);
        }
        let record: Self = serde_json::from_slice(bytes).map_err(|_| RecordError::Unreadable)?;
        let mut files = std::collections::BTreeSet::new();
        let mut names = std::collections::BTreeSet::new();
        for node in record.nodes.as_slice() {
            for package in node.packages.as_slice() {
                if !files.insert(&package.file)
                    || !names.insert(&package.name)
                    || !node.pkgnames.as_slice().contains(&package.name)
                {
                    return Err(RecordError::Inconsistent);
                }
            }
        }
        Ok(record)
    }

    /// The node and package of `file`, if the record has it.
    pub fn package(&self, file: &PackageFileName) -> Option<(&RecordNode, &RecordPackage)> {
        self.nodes.as_slice().iter().find_map(|node| {
            node.packages
                .as_slice()
                .iter()
                .find(|package| package.file == *file)
                .map(|package| (node, package))
        })
    }

    /// Every file the record names, in its order.
    pub fn files(&self) -> impl Iterator<Item = &PackageFileName> {
        self.nodes
            .as_slice()
            .iter()
            .flat_map(|node| node.packages.as_slice().iter().map(|package| &package.file))
    }
}

#[cfg(test)]
mod tests;
