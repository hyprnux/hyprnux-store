//! `IgnorePkg` and `IgnoreGroup`, checked before anything runs.
//!
//! pacman asks `X is in IgnorePkg/IgnoreGroup. Install anyway?` only in the
//! commit run: print mode and the download step accept an ignored target
//! without a word (a recorded run installs it into the plan). So the store
//! checks its own targets against the user's `pacman.conf` lists and
//! refuses, instead of letting the commit answer yes for the user.
//!
//! An ignored *dependency* or pending *upgrade* is different: pacman skips
//! it with a warning and the rest goes on, which is the user's own setting
//! at work, not a choice pacman makes for them.

use super::refusal::{IgnoredBy, IgnoredTarget, Refusal};
use super::shown::ShownText;
use crate::backend::pacman::fnmatch::deciding_pattern;
use crate::ident::RepoPkg;

/// A target with the groups its sync database entry lists (`%GROUPS%`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupedTarget {
    pub package: RepoPkg,
    pub groups: Vec<String>,
}

/// Refuses when a target matches `IgnorePkg` (by package name) or
/// `IgnoreGroup` (by any of its groups), the way libalpm's
/// `alpm_pkg_should_ignore` does: each entry is a shell glob (`*`, `?`,
/// `[...]`, `[[:alpha:]]`), and the list is read as libalpm's
/// `_alpm_fnmatch_patterns` reads it: from the last entry to the first, the
/// first match decides, and a leading `!` turns the entry into an
/// exception (`IgnorePkg = linux* !linux-firmware` ignores every kernel
/// package but the firmware). A leading `\` is dropped, which is how an
/// entry that really starts with `!` is written.
///
/// Plugs in at planning time, with the lists from `pacman-conf IgnorePkg`
/// and `pacman-conf IgnoreGroup` (exec seam, local read) and the groups
/// from the sync databases. Pure: nothing is read here.
///
/// The glob covers `*`, `?`, bracket sets with ranges, negation and POSIX
/// classes. Anything it does not know is read as a literal character, which
/// can only under-report (the commit still reports a question pacman
/// answered, [`Chosen::IgnoredInstalled`](super::Chosen)).
pub fn ignored_targets(
    targets: &[GroupedTarget],
    ignore_pkgs: &[String],
    ignore_groups: &[String],
) -> Result<(), Refusal> {
    let hits: Vec<IgnoredTarget> = targets
        .iter()
        .filter_map(|target| {
            let name = target.package.name();
            let by = deciding_pattern(ignore_pkgs, name.as_str())
                .map(|pattern| IgnoredBy::Package(ShownText::new(pattern)))
                .or_else(|| {
                    target.groups.iter().find_map(|group| {
                        deciding_pattern(ignore_groups, group)
                            .map(|_| IgnoredBy::Group(ShownText::new(group)))
                    })
                })?;
            Some(IgnoredTarget {
                package: name.clone(),
                by: Some(by),
            })
        })
        .collect();
    if hits.is_empty() {
        Ok(())
    } else {
        Err(Refusal::Ignored { targets: hits })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(pkg: &str, groups: &[&str]) -> GroupedTarget {
        GroupedTarget {
            package: pkg.parse().unwrap(),
            groups: groups.iter().map(|g| g.to_string()).collect(),
        }
    }

    fn list(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn an_exception_in_ignore_pkg_lifts_the_refusal() {
        let targets = [
            target("core/linux-firmware", &[]),
            target("core/linux", &[]),
        ];
        let Err(Refusal::Ignored { targets: hits }) =
            ignored_targets(&targets, &list(&["linux*", "!linux-firmware"]), &[])
        else {
            panic!()
        };
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].package.as_str(), "linux");
        // The same exception for a group.
        let grouped = [target("extra/a", &["g1"]), target("extra/b", &["g2"])];
        let Err(Refusal::Ignored { targets: hits }) =
            ignored_targets(&grouped, &[], &list(&["g*", "!g2"]))
        else {
            panic!()
        };
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].package.as_str(), "a");
    }

    #[test]
    fn a_target_in_ignore_pkg_or_ignore_group_is_refused() {
        let targets = [
            target("extra/tree", &[]),
            target("extra/vlc", &["vlc-plugins"]),
            target("extra/clean", &["media"]),
        ];
        assert_eq!(
            ignored_targets(&targets, &list(&["other"]), &list(&["nope"])),
            Ok(())
        );
        assert_eq!(ignored_targets(&[], &list(&["*"]), &list(&["*"])), Ok(()));

        let Err(Refusal::Ignored { targets: hits }) =
            ignored_targets(&targets, &list(&["tre?"]), &list(&["vlc-*"]))
        else {
            panic!()
        };
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].package.as_str(), "tree");
        assert_eq!(hits[0].by, Some(IgnoredBy::Package(ShownText::new("tre?"))));
        assert_eq!(hits[1].package.as_str(), "vlc");
        assert_eq!(
            hits[1].by,
            Some(IgnoredBy::Group(ShownText::new("vlc-plugins")))
        );
    }

    #[test]
    fn the_repository_does_not_matter_only_the_name() {
        let targets = [target("custom/tree", &[])];
        assert!(ignored_targets(&targets, &list(&["tree"]), &[]).is_err());
        assert!(ignored_targets(&targets, &list(&["extra/tree"]), &[]).is_ok());
    }
}
