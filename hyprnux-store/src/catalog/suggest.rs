//! Suggestions, never applied: a Flathub app and a catalog app
//! that may be one app, by their name and upstream, which merging never
//! reads (`flatpak_link` joins by identifiers only).
//!
//! A pair is suggested when both hold:
//!
//! - their names are equal once normalized ([`normalized_name`]: the
//!   untranslated name, folded as the search folds it, letters and digits
//!   only);
//! - an upstream of each, the homepage or the `vcs-browser` normalized as
//!   the AUR's variants are ([`normalized_upstream`]), is the same.
//!
//! Only apps nothing joined are paired: an app only Flathub offers (no
//! other remote's offer, no other source's) and a catalog app with no
//! Flathub offer yet. The pairs of `NEVER_JOINED` are never suggested. The
//! result is sorted and holds each pair once, so it does not depend on the
//! order of the entries. It is counted (`Counts::suggestions`, printed by
//! `--check-catalog`) and Advanced shows one line on each app's page; Basic
//! shows nothing, and nothing is merged.

use std::collections::{BTreeMap, BTreeSet};

use hyprnux_flathub_file::FLATHUB_REMOTE_NAME;

use super::community::variant::normalized_upstream;
use super::flatpak_link::{never_joined, normalize, NEVER_JOINED};
use super::merge::{AppEntry, Entry};
use super::{Lang, PackageKey};
use crate::ident::AppId;
use crate::search_text;

/// A catalog app and a Flathub app that may be one app.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Suggestion {
    pub catalog: AppId,
    pub flathub: AppId,
}

/// The suggestions of one build.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Suggestions {
    /// Sorted, each once.
    pairs: Vec<Suggestion>,
    /// The first other app of each app, by the order of `pairs`.
    other: BTreeMap<AppId, AppId>,
}

impl Suggestions {
    /// The suggestions among `entries` (see the module docs).
    pub fn of(entries: &[Entry]) -> Self {
        Self::with_guard(entries, NEVER_JOINED)
    }

    /// [`Self::of`] with the never-joined pairs `guard`.
    fn with_guard(entries: &[Entry], guard: &[(&str, &str)]) -> Self {
        let apps = entries.iter().filter_map(|entry| match entry {
            Entry::App(app) => Some(app),
            _ => None,
        });
        let mut catalog: BTreeMap<String, Vec<(&AppEntry, BTreeSet<String>)>> = BTreeMap::new();
        let mut flathub: Vec<(String, &AppEntry, BTreeSet<String>)> = Vec::new();
        for app in apps {
            let side = side_of(app);
            if side == Side::Neither {
                continue;
            }
            let Some(name) = name_of(app) else {
                continue;
            };
            let upstreams = upstreams_of(app);
            if upstreams.is_empty() {
                continue;
            }
            match side {
                Side::Catalog => catalog.entry(name).or_default().push((app, upstreams)),
                Side::Flathub => flathub.push((name, app, upstreams)),
                Side::Neither => {}
            }
        }
        let mut pairs: BTreeSet<Suggestion> = BTreeSet::new();
        for (name, lone, upstreams) in &flathub {
            let flathub_norm = normalize(lone.app.id().as_str());
            for (app, theirs) in catalog.get(name).into_iter().flatten() {
                if upstreams.is_disjoint(theirs) || never_joined(guard, &app.app, flathub_norm) {
                    continue;
                }
                pairs.insert(Suggestion {
                    catalog: app.app.id().clone(),
                    flathub: lone.app.id().clone(),
                });
            }
        }
        Self::of_pairs(pairs)
    }

    /// The suggestions `pairs`, each once and sorted.
    fn of_pairs(pairs: BTreeSet<Suggestion>) -> Self {
        let pairs: Vec<Suggestion> = pairs.into_iter().collect();
        let mut other = BTreeMap::new();
        for pair in &pairs {
            other
                .entry(pair.catalog.clone())
                .or_insert_with(|| pair.flathub.clone());
            other
                .entry(pair.flathub.clone())
                .or_insert_with(|| pair.catalog.clone());
        }
        Self { pairs, other }
    }

    /// How many pairs.
    pub fn len(&self) -> usize {
        self.pairs.len()
    }

    /// The other app of the first pair `id` is in: what its page says.
    pub fn other(&self, id: &AppId) -> Option<&AppId> {
        self.other.get(id)
    }

    #[cfg(test)]
    pub fn pairs(&self) -> &[Suggestion] {
        &self.pairs
    }

    /// The one suggestion of `catalog` and `flathub`, for a page's test.
    #[cfg(test)]
    pub fn one(catalog: AppId, flathub: AppId) -> Self {
        Self::of_pairs(BTreeSet::from([Suggestion { catalog, flathub }]))
    }
}

/// Which side of a pair an app can be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Side {
    /// A pacman package's, with no Flathub offer.
    Catalog,
    /// Flathub's offers only.
    Flathub,
    Neither,
}

fn side_of(app: &AppEntry) -> Side {
    let offerings = app.app.offerings();
    let flathub = |key: &PackageKey| matches!(key, PackageKey::Flatpak { remote, .. } if remote.as_str() == FLATHUB_REMOTE_NAME);
    if offerings.iter().all(|offering| flathub(&offering.key)) {
        return Side::Flathub;
    }
    let pacman = offerings
        .iter()
        .any(|offering| matches!(offering.key, PackageKey::Pacman { .. }));
    let joined = offerings.iter().any(|offering| flathub(&offering.key));
    if pacman && !joined {
        Side::Catalog
    } else {
        Side::Neither
    }
}

/// The app's untranslated name (else its English one), normalized.
fn name_of(app: &AppEntry) -> Option<String> {
    let en: Lang = "en".parse().ok()?;
    let name = app.app.offerings().first()?.listing.name.get(&en)?;
    let name = normalized_name(name);
    (!name.is_empty()).then_some(name)
}

/// `name` folded as the search folds it, letters and digits only:
/// « Visual Studio Code » and "visual-studio-code" are the same.
fn normalized_name(name: &str) -> String {
    search_text::fold(name)
        .chars()
        .filter(|c| c.is_alphanumeric())
        .collect()
}

fn upstreams_of(app: &AppEntry) -> BTreeSet<String> {
    app.upstreams
        .iter()
        .filter_map(|url| normalized_upstream(url))
        .collect()
}

#[cfg(test)]
mod tests;
