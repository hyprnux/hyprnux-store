//! What the store itself installed from the community's recipes:
//! `community-installs.json` in the state folder, one name and version per
//! package an AUR install of the window took to its end (the review, the
//! build, the person's yes, the install), with the recipe it was built from
//! (its package base, the AUR commit and the time). Only such a package, still
//! installed at that version, goes into a queue of the Updates screen: a
//! package installed some other way (a local build, a removed third-party
//! repository, a file installed by hand) may share its name with a
//! community recipe of another author, and is updated only on its own
//! line, through the full flow.
//!
//! ```json
//! { "version": 2, "packages": [ { "name": "zqxpaint-bin", "version": "1.2-1",
//!   "base": "zqxpaint-bin", "commit": "0123456789abcdef0123456789abcdef01234567",
//!   "installed_at": 1790000000 } ] }
//! ```
//!
//! **Version 2** is what is written. An install is recorded only with the
//! commit its snapshot said ([`Install`] has no way to hold one without it):
//! a build that cannot say which commit it was is not recorded, which only
//! narrows a queue. **Version 1**, which had a name and a version only, is
//! still read, and its entries stay in a file written as version 2 with no
//! `base`, `commit` or `installed_at`: an entry has all three or none, and
//! the ones without are the store's own as they were (the automatic path is
//! unchanged). An older store reading a version 2 file reads it as empty,
//! which only narrows its queue.
//!
//! The file only narrows a queue, never widens it. **Reading** never fails:
//! a file that is missing, not a regular file, a link, not ours or open to
//! others, larger than [`MAX_FILE`], not version 1 or 2, with more than
//! [`MAX_ENTRIES`] entries or with one entry out of the rules (a name, a
//! version, a base or a commit the store's own types refuse, one or two of
//! the three recipe fields, or any of them in a version 1 file) reads as
//! empty, and a queue then takes nothing. **Writing** is the window's alone,
//! off its UI thread:
//! after an install that ended well, and after a removal made in the
//! window (its names are dropped). It goes through `updates.json`'s atomic
//! write in the held folder; a write that fails only logs, and the file
//! stays as it was.

use std::collections::BTreeMap;
use std::io::Write as _;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use super::file::{read_bounded, write_named};
use crate::ident::{AurBase, CommitId, PackageName, PackageVersion};
use crate::private_dir::PrivateDirError;
use crate::state_dir::{StateDir, StateDirError, StateFolder};

/// The file's name in the state folder.
pub const NAME: &str = "community-installs.json";
/// The version written.
pub const VERSION: u32 = 2;
/// The earlier version, still read.
const FIRST_VERSION: u32 = 1;
/// The packages kept at most.
pub const MAX_ENTRIES: usize = 4096;
/// The file's size at most, checked before it is written and when read.
pub const MAX_FILE: usize = 512 * 1024;

/// One write at a time: two installs that end close together each read the
/// file and write it back.
static WRITING: Mutex<()> = Mutex::new(());

/// The packages the store installed, each at the version it installed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StoreInstalls {
    by_name: BTreeMap<PackageName, Kept>,
}

/// One kept package: the version, and the recipe it came from when the entry
/// has it (not the ones carried over from version 1).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Kept {
    version: PackageVersion,
    recipe: Option<Recipe>,
}

/// The recipe a package was built from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recipe {
    /// The AUR package base it was built from.
    pub base: AurBase,
    /// The AUR commit the snapshot was.
    pub commit: CommitId,
    /// When the store installed it, seconds since the epoch.
    pub installed_at: u64,
}

/// One install to record. The commit is not optional: an install whose
/// snapshot did not say its commit is not one to record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Install {
    pub name: PackageName,
    pub version: PackageVersion,
    pub recipe: Recipe,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct OnDisk {
    version: u32,
    packages: Vec<Entry>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    name: PackageName,
    version: PackageVersion,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    base: Option<AurBase>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    commit: Option<CommitId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    installed_at: Option<u64>,
}

impl Entry {
    /// The entry as kept, or `None` when it is out of the rules: its recipe
    /// fields are all there or none, and none in a version 1 file.
    fn kept(self, file_version: u32) -> Option<(PackageName, Kept)> {
        let recipe = match (self.base, self.commit, self.installed_at) {
            (None, None, None) => None,
            (Some(base), Some(commit), Some(installed_at)) if file_version == VERSION => {
                Some(Recipe {
                    base,
                    commit,
                    installed_at,
                })
            }
            _ => return None,
        };
        Some((
            self.name,
            Kept {
                version: self.version,
                recipe,
            },
        ))
    }
}

/// What a write records.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// These packages were installed by the store's AUR flow, at these
    /// versions, from these recipes.
    Installed(Vec<Install>),
    /// These packages were removed in the window.
    Removed(Vec<PackageName>),
}

/// Why the file was not written; it is as it was.
#[derive(Debug, thiserror::Error)]
pub enum StoreInstallsError {
    #[error("the state folder cannot be used: {0}")]
    State(#[from] StateDirError),
    #[error("the list cannot be encoded: {0}")]
    Encode(#[from] serde_json::Error),
    #[error("the list is larger than {MAX_FILE} bytes")]
    TooLarge,
    #[error("{0}")]
    Folder(#[from] PrivateDirError),
}

impl StoreInstalls {
    /// The file of `state`, or an empty list for any deviation (module
    /// docs); empty for the refusing seam.
    pub fn read(state: &StateDir) -> Self {
        match state.open() {
            Ok(Some(folder)) => Self::read_in(&folder),
            Ok(None) | Err(_) => Self::default(),
        }
    }

    fn read_in(folder: &StateFolder) -> Self {
        let Some(bytes) = read_bounded(folder.fd(), folder.uid(), NAME, MAX_FILE) else {
            return Self::default();
        };
        let Ok(file) = serde_json::from_slice::<OnDisk>(&bytes) else {
            return Self::default();
        };
        if ![FIRST_VERSION, VERSION].contains(&file.version) || file.packages.len() > MAX_ENTRIES {
            return Self::default();
        }
        let version = file.version;
        let Some(by_name) = file
            .packages
            .into_iter()
            .map(|entry| entry.kept(version))
            .collect::<Option<BTreeMap<_, _>>>()
        else {
            return Self::default();
        };
        Self { by_name }
    }

    /// Whether the store installed `name` at exactly `version`.
    pub fn holds(&self, name: &PackageName, version: &str) -> bool {
        self.by_name
            .get(name)
            .is_some_and(|kept| kept.version.as_str() == version)
    }

    /// The recipe the store built `name` at exactly `version` from, when the
    /// entry has it: not the ones carried over from version 1.
    #[cfg_attr(not(test), allow(dead_code))] // only the tests read it: no update checks it yet
    pub fn recipe(&self, name: &PackageName, version: &str) -> Option<&Recipe> {
        let kept = self.by_name.get(name)?;
        (kept.version.as_str() == version)
            .then_some(kept.recipe.as_ref())
            .flatten()
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.by_name.is_empty()
    }

    /// The list with `change` applied. A list already at [`MAX_ENTRIES`]
    /// takes no new name (a new version of a kept one still replaces it).
    fn with(mut self, change: &Change) -> Self {
        match change {
            Change::Installed(packages) => {
                for install in packages {
                    let name = &install.name;
                    if self.by_name.contains_key(name) || self.by_name.len() < MAX_ENTRIES {
                        self.by_name.insert(
                            name.clone(),
                            Kept {
                                version: install.version.clone(),
                                recipe: Some(install.recipe.clone()),
                            },
                        );
                    }
                }
            }
            Change::Removed(names) => {
                for name in names {
                    self.by_name.remove(name);
                }
            }
        }
        self
    }

    fn encode(&self) -> Result<Vec<u8>, serde_json::Error> {
        let file = OnDisk {
            version: VERSION,
            packages: self
                .by_name
                .iter()
                .map(|(name, kept)| Entry {
                    name: name.clone(),
                    version: kept.version.clone(),
                    base: kept.recipe.as_ref().map(|recipe| recipe.base.clone()),
                    commit: kept.recipe.as_ref().map(|recipe| recipe.commit),
                    installed_at: kept.recipe.as_ref().map(|recipe| recipe.installed_at),
                })
                .collect(),
        };
        let mut bytes = serde_json::to_vec(&file)?;
        bytes.push(b'\n');
        Ok(bytes)
    }

    /// Applies `change` to the file of `state` and writes it back. Nothing
    /// is written for the refusing seam, nor when nothing changes. Blocks:
    /// run it off the UI thread.
    pub fn record(state: &StateDir, change: &Change) -> Result<(), StoreInstallsError> {
        let _one = WRITING
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(folder) = state.open()? else {
            return Ok(());
        };
        let before = Self::read_in(&folder);
        let after = before.clone().with(change);
        if after == before {
            return Ok(());
        }
        let bytes = after.encode()?;
        if bytes.len() > MAX_FILE {
            return Err(StoreInstallsError::TooLarge);
        }
        write_named(&folder, NAME, &bytes, |out, bytes| out.write_all(bytes))?;
        Ok(())
    }
}

impl Install {
    /// An install of `name` at `version` from a fixed recipe: for the tests
    /// that only need the store to hold it.
    #[cfg(test)]
    pub fn for_test(name: &str, version: &str) -> Self {
        Self {
            name: name.parse().unwrap(),
            version: version.parse().unwrap(),
            recipe: Recipe {
                base: name.parse().unwrap(),
                commit: "0123456789abcdef0123456789abcdef01234567".parse().unwrap(),
                installed_at: 1_790_000_000,
            },
        }
    }
}

#[cfg(test)]
mod tests;
