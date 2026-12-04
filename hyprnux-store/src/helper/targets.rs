//! The helper's own sync databases, read after the download step, and what
//! they say of the request's targets (`docs/privileged-helper.md` section 4,
//! `install`).
//!
//! The databases are the ones the download step fetched into the run
//! folder's `db/sync/`, read by descriptor from that folder
//! ([`read_database_in`]): each a regular file of root's that no one else
//! may write, never followed through a link, never the user's copy. A
//! repository with no file there was not synced by pacman (its `Usage` has
//! no `Sync`) and lists nothing.
//!
//! Each `install` target must name a package, not a group, that these
//! databases list, from a repository whose `Usage` holds `Install`:
//!
//! - `repo/name`: that repository must list `name`;
//! - a bare `name`: the first repository pacman looks a bare name up in
//!   ([`RepoOrder::install_repos`]) that lists it.
//!
//! A target no repository lists as a package is a group when some package
//! of those repositories names it in `%GROUPS%`, else unknown.

use std::collections::{HashMap, HashSet};
use std::os::fd::BorrowedFd;

use crate::backend::pacman::argv::RootTarget;
use crate::backend::pacman::conf::RepoOrder;
use crate::backend::pacman::syncdb::{read_database_in, DbReadError, DbReadKind};
use crate::helper::protocol::{Detail, Reason, Refusal, RefusalCode};
use crate::ident::{PackageName, RepoName, RepoPkg};

/// One repository's database, indexed.
#[derive(Debug, Default)]
struct RepoIndex {
    /// Each package's version and `%CSIZE%`.
    packages: HashMap<PackageName, (String, Option<u64>)>,
    /// Every group its packages name.
    groups: HashSet<String>,
}

/// The helper's databases, by repository.
#[derive(Debug, Default)]
pub struct HelperDbs {
    repos: HashMap<RepoName, RepoIndex>,
}

/// Why a target was refused, with its index in the request (from 0).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TargetRefusal {
    Group { index: usize },
    Unknown { index: usize },
    NotForInstall { index: usize, repo: RepoName },
}

impl TargetRefusal {
    /// `refused request`, exit 2, naming the target by its index and name
    /// (and the repository for one without `Install`).
    pub fn refusal(&self, targets: &[RootTarget]) -> Refusal {
        let (index, reason, repo) = match self {
            Self::Group { index } => (*index, Reason::Group, None),
            Self::Unknown { index } => (*index, Reason::UnknownTarget, None),
            Self::NotForInstall { index, repo } => {
                (*index, Reason::NotForInstall, Some(repo.clone()))
            }
        };
        Refusal {
            code: RefusalCode::Request,
            detail: Detail {
                reason: Some(reason),
                target: u32::try_from(index).ok(),
                name: targets.get(index).map(|target| target.name().clone()),
                repo,
                ..Detail::default()
            },
        }
    }
}

impl HelperDbs {
    /// Reads every repository of `order` from `sync`, the run folder's
    /// `db/sync/`, each file held to `owner`.
    pub fn read(order: &RepoOrder, sync: BorrowedFd<'_>, owner: u32) -> Result<Self, DbReadError> {
        let mut repos = HashMap::new();
        for repo in order.repos() {
            let database = match read_database_in(sync, repo, owner, true) {
                Ok(database) => database,
                Err(DbReadError {
                    kind: DbReadKind::Io(why),
                    ..
                }) if why.kind() == std::io::ErrorKind::NotFound => {
                    repos.insert(repo.clone(), RepoIndex::default());
                    continue;
                }
                Err(error) => return Err(error),
            };
            let mut index = RepoIndex::default();
            for (at, record) in database.records.into_iter().enumerate() {
                let facts = database.facts.get(at).and_then(Option::as_ref);
                if let Some(facts) = facts {
                    index
                        .groups
                        .extend(facts.groups.iter().map(|group| group.to_string()));
                }
                index.packages.insert(
                    record.name,
                    (
                        record.version.as_str().to_string(),
                        facts.and_then(|facts| facts.download_bytes),
                    ),
                );
            }
            repos.insert(repo.clone(), index);
        }
        Ok(Self { repos })
    }

    /// The version and `%CSIZE%` `repo` lists for `package`'s name.
    pub fn package(&self, package: &RepoPkg) -> Option<(&str, Option<u64>)> {
        self.repos
            .get(package.repo())?
            .packages
            .get(package.name())
            .map(|(version, size)| (version.as_str(), *size))
    }

    fn lists(&self, repo: &RepoName, name: &PackageName) -> bool {
        self.repos
            .get(repo)
            .is_some_and(|index| index.packages.contains_key(name))
    }

    fn has_group(&self, repo: &RepoName, name: &PackageName) -> bool {
        self.repos
            .get(repo)
            .is_some_and(|index| index.groups.contains(name.as_str()))
    }

    /// Checks each target as the module says, in the request's order; the
    /// first refused one answers.
    pub fn check_targets(
        &self,
        targets: &[RootTarget],
        order: &RepoOrder,
    ) -> Result<(), TargetRefusal> {
        for (index, target) in targets.iter().enumerate() {
            let name = target.name();
            let (found, searched): (Option<RepoName>, Vec<RepoName>) = match target {
                RootTarget::Repo(pkg) => (
                    self.lists(pkg.repo(), name).then(|| pkg.repo().clone()),
                    vec![pkg.repo().clone()],
                ),
                RootTarget::Name(_) => {
                    let searched: Vec<RepoName> = order.install_repos().cloned().collect();
                    let found = searched.iter().find(|repo| self.lists(repo, name)).cloned();
                    (found, searched)
                }
            };
            match found {
                Some(repo) => {
                    if !order.usage(&repo).is_some_and(|usage| usage.has_install()) {
                        return Err(TargetRefusal::NotForInstall { index, repo });
                    }
                }
                None if searched.iter().any(|repo| self.has_group(repo, name)) => {
                    return Err(TargetRefusal::Group { index });
                }
                None => return Err(TargetRefusal::Unknown { index }),
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(text: &str) -> PackageName {
        text.parse().unwrap()
    }

    fn repo(text: &str) -> RepoName {
        text.parse().unwrap()
    }

    /// `core` (all usages), `extra` (all), `search` (`Search` only),
    /// `upgrades` (`Upgrade` only).
    fn order() -> RepoOrder {
        RepoOrder::parse(
            b"[options]\n[core]\n[extra]\n[search]\nUsage = Search\n[upgrades]\nUsage = Upgrade\n",
        )
        .unwrap()
    }

    fn dbs() -> HelperDbs {
        let mut repos = HashMap::new();
        let index = |packages: &[&str], groups: &[&str]| RepoIndex {
            packages: packages
                .iter()
                .map(|p| (name(p), ("1-1".to_string(), Some(10))))
                .collect(),
            groups: groups.iter().map(|g| g.to_string()).collect(),
        };
        repos.insert(repo("core"), index(&["bash"], &["base-devel"]));
        repos.insert(
            repo("extra"),
            index(&["tree", "vlc"], &["kde-applications"]),
        );
        repos.insert(repo("search"), index(&["hidden"], &[]));
        repos.insert(repo("upgrades"), index(&["newer", "tree"], &[]));
        HelperDbs { repos }
    }

    fn check(targets: &[&str]) -> Result<(), TargetRefusal> {
        let targets: Vec<RootTarget> = targets
            .iter()
            .map(|t| match t.parse::<RepoPkg>() {
                Ok(pkg) => RootTarget::Repo(pkg),
                Err(_) => RootTarget::Name(name(t)),
            })
            .collect();
        dbs().check_targets(&targets, &order())
    }

    #[test]
    fn listed_packages_from_install_repositories_pass() {
        assert_eq!(check(&["extra/tree", "bash", "vlc"]), Ok(()));
        // The first install repository that lists it wins: `extra`.
        assert_eq!(check(&["tree"]), Ok(()));
    }

    #[test]
    fn a_group_is_refused_as_a_group() {
        assert_eq!(
            check(&["vlc", "base-devel"]),
            Err(TargetRefusal::Group { index: 1 })
        );
        assert_eq!(
            check(&["extra/kde-applications"]),
            Err(TargetRefusal::Group { index: 0 })
        );
        // A group of another repository than the one named is unknown there.
        assert_eq!(
            check(&["extra/base-devel"]),
            Err(TargetRefusal::Unknown { index: 0 })
        );
    }

    #[test]
    fn a_target_no_database_lists_is_unknown() {
        assert_eq!(
            check(&["nothere"]),
            Err(TargetRefusal::Unknown { index: 0 })
        );
        assert_eq!(
            check(&["core/tree"]),
            Err(TargetRefusal::Unknown { index: 0 })
        );
        // A bare name is not looked up where pacman would not look.
        assert_eq!(check(&["hidden"]), Err(TargetRefusal::Unknown { index: 0 }));
    }

    /// A repository whose `Usage` has no `Install`: named, or the first
    /// that lists a bare name (an `Upgrade`-only one is looked in).
    #[test]
    fn a_repository_without_install_usage_is_refused() {
        assert_eq!(
            check(&["search/hidden"]),
            Err(TargetRefusal::NotForInstall {
                index: 0,
                repo: repo("search")
            })
        );
        assert_eq!(
            check(&["newer"]),
            Err(TargetRefusal::NotForInstall {
                index: 0,
                repo: repo("upgrades")
            })
        );
    }

    #[test]
    fn a_target_refusal_names_its_target() {
        let targets = [
            RootTarget::Name(name("vlc")),
            RootTarget::Name(name("base-devel")),
        ];
        let refusal = TargetRefusal::Group { index: 1 }.refusal(&targets);
        assert_eq!(refusal.code, RefusalCode::Request);
        assert_eq!(refusal.detail.reason, Some(Reason::Group));
        assert_eq!(refusal.detail.target, Some(1));
        assert_eq!(refusal.detail.name, Some(name("base-devel")));
        let refusal = TargetRefusal::NotForInstall {
            index: 0,
            repo: repo("search"),
        }
        .refusal(&targets);
        assert_eq!(refusal.detail.reason, Some(Reason::NotForInstall));
        assert_eq!(refusal.detail.repo, Some(repo("search")));
        assert_eq!(
            TargetRefusal::Unknown { index: 0 }
                .refusal(&targets)
                .detail
                .reason,
            Some(Reason::UnknownTarget)
        );
    }

    #[test]
    fn a_plan_line_is_looked_up_with_its_size() {
        let dbs = dbs();
        assert_eq!(
            dbs.package(&"extra/tree".parse().unwrap()),
            Some(("1-1", Some(10)))
        );
        assert_eq!(dbs.package(&"core/tree".parse().unwrap()), None);
        assert_eq!(dbs.package(&"other/tree".parse().unwrap()), None);
    }
}
