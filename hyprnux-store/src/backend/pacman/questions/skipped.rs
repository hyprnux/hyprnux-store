//! An ignored dependency that another provider took the place of.
//!
//! When a dependency is in `IgnorePkg`, libalpm skips the ignored package
//! with `warning: ignoring package <name>-<version>-<release>` and, when
//! exactly one other package provides the same name, takes that one
//! instead: no question, no refusal, and the plan simply holds the other
//! package (recorded with pacman 7.1, the `ignored-dep` VM scenario). The
//! person set the ignore on purpose, so it is not refused, but the plan
//! says it (Advanced): [`ignored_replaced`] reads the download step's
//! stderr and the plan together, and [`IgnoredReplaced::text`] words it.
//!
//! Display only: the names here are validated, the warning line is
//! [`ShownText`], and nothing built from them is ever run.

use super::refusal::PkgVersion;
use super::scan::scan;
use super::shown::ShownText;
use super::walk::pkg_version;
use crate::ident::PackageName;

/// One package of the resolved plan, with the names it provides (versions
/// dropped, its own name not listed), as the sync database says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanProvider {
    pub name: PackageName,
    pub provides: Vec<PackageName>,
}

/// An ignored dependency and the package that provides it instead.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IgnoredReplaced {
    /// The ignored package pacman skipped.
    pub ignored: PackageName,
    /// The one other package of the plan that provides its name.
    pub provider: PackageName,
    /// pacman's own warning line, as printed (cleaned), shown verbatim.
    pub warning: ShownText,
}

/// The packages pacman skipped as ignored dependencies, with the warning
/// line of each, in order. The upgrade form (`warning: X: ignoring package
/// upgrade (A => B)`) is another line and not read here.
fn skipped(stderr: &[u8]) -> Vec<(PkgVersion, String)> {
    scan(stderr)
        .lines
        .into_iter()
        .filter_map(|line| {
            let named = line.strip_prefix("warning: ignoring package ")?;
            let skipped = pkg_version(named.trim_end())?;
            Some((skipped, line))
        })
        .collect()
}

/// Each ignored dependency of the download step (`stderr`) that is not in
/// the `plan` itself and that exactly one package of it provides.
///
/// Positive evidence only: no warning, an ignored package the plan still
/// holds, no provider or several in the plan (pacman would have asked, and
/// that is refused elsewhere) all say nothing.
pub fn ignored_replaced(stderr: &[u8], plan: &[PlanProvider]) -> Vec<IgnoredReplaced> {
    let mut found: Vec<IgnoredReplaced> = Vec::new();
    for (skipped, warning) in skipped(stderr) {
        let ignored = skipped.name;
        if plan.iter().any(|entry| entry.name == ignored)
            || found.iter().any(|seen| seen.ignored == ignored)
        {
            continue;
        }
        let mut providers = plan
            .iter()
            .filter(|entry| entry.provides.contains(&ignored))
            .map(|entry| &entry.name);
        if let (Some(provider), None) = (providers.next(), providers.next()) {
            found.push(IgnoredReplaced {
                ignored,
                provider: provider.clone(),
                warning: ShownText::new(&warning),
            });
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::ShownText;
    use crate::backend::pacman::questions::{ignored_replaced, IgnoredReplaced, PlanProvider};
    use crate::i18n::{keys, I18n};
    use crate::ident::PackageName;

    fn name(text: &str) -> PackageName {
        text.parse().unwrap()
    }

    fn entry(text: &str, provides: &[&str]) -> PlanProvider {
        PlanProvider {
            name: name(text),
            provides: provides.iter().map(|p| name(p)).collect(),
        }
    }

    /// The V2 VM record (pacman 7.1.0, `ignored-dep`, `IgnorePkg =
    /// v2-dep`): the download step's stderr and the plan it ended in.
    const RECORDED_STDERR: &[u8] = b"warning: ignoring package v2-dep-1-1\n";

    fn recorded_plan() -> Vec<PlanProvider> {
        vec![entry("v2-dep-alt", &["v2-dep"]), entry("v2-want", &[])]
    }

    #[test]
    fn an_ignored_dependency_replaced_by_its_other_provider_is_found() {
        assert_eq!(
            ignored_replaced(RECORDED_STDERR, &recorded_plan()),
            [IgnoredReplaced {
                ignored: name("v2-dep"),
                provider: name("v2-dep-alt"),
                warning: ShownText::new("warning: ignoring package v2-dep-1-1"),
            }]
        );
    }

    /// The sentence is plain, Advanced only, in both languages, and the
    /// warning is kept as pacman printed it.
    #[test]
    fn the_sentence_names_both_packages_and_keeps_the_warning() {
        let found = ignored_replaced(RECORDED_STDERR, &recorded_plan());
        let en = I18n::builtin_for("en");
        assert_eq!(
            found[0].text(&en),
            "v2-dep is ignored in your settings: v2-dep-alt takes its place."
        );
        let fr = I18n::builtin_for("fr");
        assert_eq!(
            found[0].text(&fr),
            "v2-dep est ignor\u{e9} dans vos r\u{e9}glages\u{a0}: v2-dep-alt le remplace."
        );
        assert_eq!(
            found[0].warning.as_str(),
            "warning: ignoring package v2-dep-1-1"
        );
        assert!(keys::PLAN_ADVANCED_IGNORED_REPLACED
            .path()
            .contains(".advanced."));
    }

    #[test]
    fn no_warning_says_nothing() {
        assert!(ignored_replaced(b"", &recorded_plan()).is_empty());
        assert!(ignored_replaced(b"warning: something else\n", &recorded_plan()).is_empty());
    }

    #[test]
    fn a_warning_for_a_package_nothing_replaced_says_nothing() {
        // No package of the plan provides it.
        let plan = vec![entry("v2-other", &["v2-else"]), entry("v2-want", &[])];
        assert!(ignored_replaced(RECORDED_STDERR, &plan).is_empty());
        // The ignored package is in the plan itself (a target asked for it).
        let plan = vec![entry("v2-dep", &[]), entry("v2-dep-alt", &["v2-dep"])];
        assert!(ignored_replaced(RECORDED_STDERR, &plan).is_empty());
        // Two providers: not a silent pick, nothing to claim.
        let plan = vec![
            entry("v2-dep-alt", &["v2-dep"]),
            entry("v2-dep-two", &["v2-dep"]),
        ];
        assert!(ignored_replaced(RECORDED_STDERR, &plan).is_empty());
    }

    /// The ignored upgrade is another warning, and not a dependency.
    #[test]
    fn an_ignored_upgrade_is_not_a_replacement() {
        let stderr = b"warning: tzdata: ignoring package upgrade (2026d-1 => 2026e-1)\n";
        let plan = vec![entry("tzdata-alt", &["tzdata"])];
        assert!(ignored_replaced(stderr, &plan).is_empty());
    }

    #[test]
    fn the_name_is_split_from_a_hyphenated_version_and_listed_once() {
        let stderr = b"warning: ignoring package lib-with-dashes-1:2.0-3\n\
                       warning: ignoring package lib-with-dashes-1:2.0-3\n";
        let plan = vec![entry("lib-alt", &["lib-with-dashes"])];
        let found = ignored_replaced(stderr, &plan);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].ignored, name("lib-with-dashes"));
    }
}
