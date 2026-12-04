//! One parsed database per repository, kept while its file is the same.
//!
//! Decompressing a database costs most of an index build, and a rebuild
//! after a change usually touches one of them (an upgrade replaces the
//! databases that changed, `pacman -D` none). The cache keeps each
//! repository's [`SyncIndex`] with the [`FileStamp`] of the file it was read
//! from (identity, size, modification and change times) and hands the same
//! [`Arc`] back while the stamp is the same, as
//! [`SyncIndexCache`](crate::backend::pacman::syncdb::SyncIndexCache) does for
//! the whole copy. It is per repository so that a database that cannot be
//! read leaves the others usable.
//!
//! **Doubt is never cached.** The stamp is taken before the read and again
//! after it, and an index is kept only when the file did not change in
//! between; a read error is returned and forgotten.

use std::collections::HashMap;
use std::sync::Arc;

use crate::backend::pacman::dbcopy::RuntimeDbCopy;
use crate::backend::pacman::syncdb::{DbReadError, SyncIndex};
use crate::backend::stamp::FileStamp;
use crate::ident::RepoName;

/// What is left of the bounds for the repositories not read yet: each read
/// holds to it, so memory stays bounded while the databases are read one by
/// one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Budget {
    pub packages: usize,
    pub items: usize,
}

#[derive(Debug, Default)]
pub struct RepoIndexCache {
    kept: HashMap<RepoName, (FileStamp, Arc<SyncIndex>)>,
}

impl RepoIndexCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// The index of `repo` in `copy`: the kept one when its file is as it
    /// was, else read anew within `budget`.
    pub fn read(
        &mut self,
        copy: &RuntimeDbCopy,
        repo: &RepoName,
        budget: Budget,
    ) -> Result<Arc<SyncIndex>, Arc<DbReadError>> {
        let path = copy.sync_dir().join(format!("{repo}.db"));
        let before = FileStamp::open(&path).ok();
        if let (Some(before), Some((stamp, index))) = (before, self.kept.get(repo)) {
            if *stamp == before {
                return Ok(Arc::clone(index));
            }
        }
        match SyncIndex::read_repo_bounded(copy, repo, budget.packages, budget.items) {
            Ok(index) => {
                let index = Arc::new(index);
                match before {
                    Some(before) if FileStamp::open(&path).ok() == Some(before) => {
                        self.kept.insert(repo.clone(), (before, Arc::clone(&index)));
                    }
                    _ => {
                        self.kept.remove(repo);
                    }
                }
                Ok(index)
            }
            Err(error) => {
                self.kept.remove(repo);
                Err(Arc::new(error))
            }
        }
    }

    /// Forgets the repositories that are not in `repos` any more.
    pub fn retain(&mut self, repos: &[RepoName]) {
        self.kept.retain(|repo, _| repos.contains(repo));
    }

    /// How many repositories are kept, for the tests.
    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.kept.len()
    }
}
