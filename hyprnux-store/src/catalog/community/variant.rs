//! One page per AUR software: which packages of the archive are variants of
//! one another, and which variant an install takes.
//!
//! **Kinds, by name only.** `foo-bin` is the author's prebuilt binary
//! ([`VariantKind::Binary`]), `foo-git` the development version built from
//! the latest commit ([`VariantKind::Nightly`]), and any other name the
//! package built on this computer ([`VariantKind::Build`]). The stem is the
//! name without that suffix. A name whose stem ends in another
//! version-control suffix ([`OTHER_VCS_SUFFIXES`]: `foo-hg`, `foo-svn-bin`)
//! never joins a group; v1 does not install those.
//!
//! **Grouping needs a second signal.** Two packages are variants of one
//! software only when their stems are equal AND their upstream URLs are
//! equal once normalized ([`normalized_upstream`]: scheme and host in lower
//! case, the default port, a trailing `/` and `.git` dropped); a missing or
//! unparsable URL on either side never matches. The name alone never merges
//! two packages. So the packages of one stem part by upstream: each part is
//! one item, and a variant with no plain package (`foo-bin` and `foo-git`)
//! groups with its sibling under the same rule. Each part holds at most one
//! package per kind (the names are distinct), its order is [`VariantKind`]'s
//! and nothing depends on the archive's order, so there is no tie to break.
//!
//! **What is not checked here.** The metadata archive the store reads has no
//! `provides` or `conflicts`: a variant that does not provide its stem, or
//! that a group should not hold, is caught where they are, in the reviewed
//! `.SRCINFO` of the build plan.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::{AurEntry, Variant};
use crate::aur::archive::AurPackage;
use crate::url::Url;

/// How a variant gets on the computer. The order is the page's: its title
/// comes from the first variant it holds, and an install that has to ask
/// lists the kinds in this order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VariantKind {
    /// Built on this computer from the package's recipe (the plain name).
    Build,
    /// `-bin`: the author's prebuilt binary, downloaded as is. It is not
    /// built on this computer and its source is not reviewed: the plan must
    /// say so.
    Binary,
    /// `-git`: the development version, built here from the latest commit.
    Nightly,
}

impl VariantKind {
    /// The name suffix of each kind but [`Build`](Self::Build).
    const SUFFIXES: [(&'static str, Self); 2] = [("-bin", Self::Binary), ("-git", Self::Nightly)];
}

/// Version-control suffixes other than `-git`: their packages stay alone.
pub const OTHER_VCS_SUFFIXES: [&str; 6] = ["-hg", "-svn", "-bzr", "-fossil", "-darcs", "-cvs"];

/// The stem and kind of the package `name`, by its suffix alone.
fn stem_and_kind(name: &str) -> (&str, VariantKind) {
    VariantKind::SUFFIXES
        .iter()
        .find_map(|(suffix, kind)| {
            name.strip_suffix(suffix)
                .filter(|stem| !stem.is_empty())
                .map(|stem| (stem, *kind))
        })
        .unwrap_or((name, VariantKind::Build))
}

/// The stem and kind of the package `name`; `None` for a name that never
/// groups (its stem ends in one of [`OTHER_VCS_SUFFIXES`]).
pub fn split(name: &str) -> Option<(&str, VariantKind)> {
    let (stem, kind) = stem_and_kind(name);
    let vcs = OTHER_VCS_SUFFIXES.iter().any(|suffix| {
        stem.strip_suffix(suffix)
            .is_some_and(|rest| !rest.is_empty())
    });
    (!vcs).then_some((stem, kind))
}

/// The kind of the package `name`, grouped or not: its suffix's, else
/// [`VariantKind::Build`] (`foo-hg` builds here too).
pub fn kind_of(name: &str) -> VariantKind {
    stem_and_kind(name).1
}

/// `upstream` as grouping compares it: parsed by the store's URL grammar
/// (`http`/`https`, ASCII, no fragment), scheme and host in lower case, the
/// default port dropped, then trailing `/` and one `.git` dropped from the
/// path. `None` for a URL the grammar refuses.
pub fn normalized_upstream(upstream: &str) -> Option<String> {
    let url = Url::parse(upstream).ok()?;
    let path = url.path().trim_end_matches('/');
    let path = path
        .strip_suffix(".git")
        .unwrap_or(path)
        .trim_end_matches('/');
    let mut out = url.origin_string();
    out.push_str(path);
    if let Some(query) = url.query() {
        out.push('?');
        out.push_str(query);
    }
    Some(out)
}

/// `packages` (distinct names) as the items they form: each a list of
/// packages with their kind, in [`VariantKind`] order and at most one per
/// kind. Groups follow the module's rule; every other package is alone.
/// Items come in the order of their first package's name.
pub fn group(packages: Vec<AurPackage>) -> Vec<Vec<(VariantKind, AurPackage)>> {
    let mut parts: BTreeMap<(String, String), Vec<(VariantKind, AurPackage)>> = BTreeMap::new();
    let mut items = Vec::new();
    for package in packages {
        let name = package.name.as_str();
        let key = split(name).zip(package.upstream.as_deref().and_then(normalized_upstream));
        match key {
            Some(((stem, kind), upstream)) => parts
                .entry((stem.to_owned(), upstream))
                .or_default()
                .push((kind, package)),
            None => items.push(vec![(kind_of(name), package)]),
        }
    }
    for mut part in parts.into_values() {
        part.sort_by_key(|(kind, _)| *kind);
        items.push(part);
    }
    items.sort_by(|a, b| a[0].1.name.cmp(&b[0].1.name));
    items
}

/// What « Installer » does on an item when no variant was chosen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Choice<'a> {
    /// Install this variant. Its kind goes to the plan, which is always
    /// shown: a [`VariantKind::Binary`] one says it is the author's prebuilt
    /// binary, not built on this computer, its source not reviewed.
    Variant(Variant<'a>),
    /// The preferred kind is not one the item has: ask which of these, in
    /// [`VariantKind`] order. Never a refusal.
    Ask(Vec<VariantKind>),
}

/// The variant an install of `entry` takes with `preferred` as the
/// person's preference (`sources.aur.preferredVariant`): that one when the
/// item has it, the only one when it has a single variant, else a question.
pub fn install_choice(entry: &AurEntry, preferred: VariantKind) -> Choice<'_> {
    let mut variants = entry.variants();
    if let (Some(only), None) = (variants.next(), variants.next()) {
        return Choice::Variant(only);
    }
    match entry.variant(preferred) {
        Some(variant) => Choice::Variant(variant),
        None => Choice::Ask(entry.variants().map(|variant| variant.kind).collect()),
    }
}

#[cfg(test)]
mod tests;
