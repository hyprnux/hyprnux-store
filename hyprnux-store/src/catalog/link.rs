//! An app's community version: the AUR packages of the [`Community`] that
//! are another way to install a catalog app, joined to it so the app keeps
//! one card and one page, with a choice of version.
//!
//! **The rule.** An AUR item joins an entry only when both hold:
//!
//! - its stem ([`variant::split`]: `telegram-desktop` for
//!   `telegram-desktop-bin`) is the name of one of the entry's offered
//!   pacman packages;
//! - its upstream URL, normalized ([`normalized_upstream`]), is the
//!   normalized `%URL%` of **that same** package, or the component's
//!   homepage or `vcs-browser`: a `foo-libs-bin` never joins on the URL of
//!   the entry's other package `foo`.
//!
//! The name alone or the URL alone never joins. An AUR item two entries
//! could claim joins neither. Of a joined item, only the variants whose
//! name no repository offers are kept: the AUR's plain `foo` would be the
//! official package's own name, which `pacman -S` resolves to the
//! repository, never to the AUR. Two variants of one kind never join one
//! entry (distinct names make it impossible; the join refuses, never
//! picks).
//!
//! **The installed one.** A kept variant that is installed is a package of
//! the local database no repository offers: the merge made it an entry of
//! its own. It is attached to the app instead (its Offering keyed as the
//! AUR's, still installed), so the app is installed once, from the AUR.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use super::community::variant::{normalized_upstream, split};
use super::community::{AurEntry, Community, Variant};
use super::merge::Entry;
use super::search::DocId;
use super::snapshot::{Item, ItemId};
use super::{App, Offering, PackageKey};
use crate::backend::pacman::index::PackageRow;
use crate::ident::PackageName;

/// The joins of one build.
#[derive(Debug, Default)]
pub struct Links {
    /// The community version of each entry that has one, by its id.
    pub by_item: HashMap<ItemId, AurEntry>,
    /// The [`Community`] items joined to an entry: no card of their own.
    pub joined: HashSet<ItemId>,
    /// The ids of the entries attached to another (an installed variant),
    /// and that other's id.
    pub attached: Vec<(ItemId, ItemId)>,
}

impl Links {
    /// Every id an entry answers to besides its own: its linked variants'
    /// and the entries attached to it.
    pub fn aliases(&self) -> impl Iterator<Item = (ItemId, &ItemId)> + '_ {
        let variants = self.by_item.iter().flat_map(|(id, entry)| {
            entry
                .offerings()
                .iter()
                .map(move |offering| (DocId::Package(offering.key.clone()), id))
        });
        let attached = self.attached.iter().map(|(from, to)| (from.clone(), to));
        variants.chain(attached)
    }
}

/// Joins the items of `community` to `entries` (the merge's, sorted by id,
/// kept so) by the module's rule, and attaches the installed variants.
pub fn link(entries: &mut Vec<Entry>, rows: &[PackageRow], community: &Community) -> Links {
    let urls: HashMap<&PackageName, &str> = rows
        .iter()
        .filter_map(|row| Some((&row.name, row.offered.as_ref()?.url.as_deref()?)))
        .collect();
    let offered: HashSet<&PackageName> = rows
        .iter()
        .filter(|row| row.offered.is_some())
        .map(|row| &row.name)
        .collect();

    // Each community item by its stem and normalized upstream: its lead's,
    // which every variant of it shares.
    let mut keyed: HashMap<(&str, String), usize> = HashMap::new();
    for (at, item) in community.items.iter().enumerate() {
        let Entry::Aur(entry) = &item.entry else {
            continue;
        };
        let lead = entry.lead();
        let PackageKey::Aur { name } = &lead.offering.key else {
            continue;
        };
        let upstream = lead.facts.upstream.as_deref().and_then(normalized_upstream);
        if let Some(((stem, _), upstream)) = split(name.as_str()).zip(upstream) {
            keyed.insert((stem, upstream), at);
        }
    }

    // What each entry claims, and who claims each item.
    let mut claims: BTreeMap<usize, BTreeSet<usize>> = BTreeMap::new();
    let mut claimants: HashMap<usize, usize> = HashMap::new();
    for (at, entry) in entries.iter().enumerate() {
        let names: Vec<&PackageName> = entry
            .offerings()
            .iter()
            .filter_map(|offering| match &offering.key {
                PackageKey::Pacman {
                    repo: Some(_),
                    name,
                } => Some(name),
                _ => None,
            })
            .collect();
        if names.is_empty() {
            continue;
        }
        let component = match entry {
            Entry::App(app) => app.upstreams.as_slice(),
            _ => &[],
        };
        let shared: BTreeSet<String> = component
            .iter()
            .map(String::as_str)
            .filter_map(normalized_upstream)
            .collect();
        for name in &names {
            // This package's own `%URL%`, never another package's.
            let own = urls.get(name).and_then(|url| normalized_upstream(url));
            for upstream in own.iter().chain(&shared) {
                if let Some(item) = keyed.get(&(name.as_str(), upstream.clone())) {
                    if claims.entry(at).or_default().insert(*item) {
                        *claimants.entry(*item).or_default() += 1;
                    }
                }
            }
        }
    }

    let mut links = Links::default();
    for (at, items) in claims {
        let items: Vec<&Item> = items
            .into_iter()
            .filter(|item| claimants[item] == 1)
            .map(|item| &community.items[item])
            .collect();
        let aur_entries = items.iter().filter_map(|item| match &item.entry {
            Entry::Aur(entry) => Some(entry),
            _ => None,
        });
        let not_offered = |variant: &Variant<'_>| match &variant.offering.key {
            PackageKey::Aur { name } => !offered.contains(name),
            _ => false,
        };
        if let Some(joined) = AurEntry::joined(aur_entries, not_offered) {
            links.by_item.insert(entries[at].id(), joined);
            links
                .joined
                .extend(items.into_iter().map(|item| item.id.clone()));
        }
    }
    attach(entries, rows, &mut links);
    links
}

/// Moves each installed variant of a linked entry into that entry.
fn attach(entries: &mut Vec<Entry>, rows: &[PackageRow], links: &mut Links) {
    let local: HashSet<&PackageName> = rows
        .iter()
        .filter(|row| row.offered.is_none() && row.installed.is_some())
        .map(|row| &row.name)
        .collect();
    let mut targets: HashMap<ItemId, ItemId> = HashMap::new();
    for (id, entry) in &links.by_item {
        for offering in entry.offerings() {
            if let PackageKey::Aur { name } = &offering.key {
                if local.contains(name) {
                    let key = PackageKey::Pacman {
                        repo: None,
                        name: name.clone(),
                    };
                    targets.insert(DocId::Package(key), id.clone());
                }
            }
        }
    }
    if targets.is_empty() {
        return;
    }
    let mut moved: Vec<(ItemId, Offering, Option<u64>)> = Vec::new();
    entries.retain(|entry| {
        let Entry::Package(package) = entry else {
            return true;
        };
        let id = entry.id();
        let Some(to) = targets.get(&id) else {
            return true;
        };
        let mut offering = package.offering().clone();
        if let PackageKey::Pacman { name, .. } = offering.key {
            offering.key = PackageKey::Aur { name };
        }
        moved.push((to.clone(), offering, package.install_date));
        links.attached.push((id, to.clone()));
        false
    });
    for (to, mut offering, install_date) in moved {
        let Ok(at) = entries.binary_search_by(|entry| entry.id().cmp(&to)) else {
            continue;
        };
        match &mut entries[at] {
            Entry::App(app) => {
                offering.listing = app.app.offerings()[0].listing.clone();
                let mut offerings = app.app.offerings().to_vec();
                offerings.push(offering);
                app.app = App::new(
                    app.app.id().clone(),
                    app.app.aliases().to_vec(),
                    app.app.kind(),
                    offerings,
                )
                .expect("an AUR key is none of the app's pacman keys");
                app.install_date = app.install_date.max(install_date);
            }
            Entry::Package(package) => {
                offering.listing = package.offering().listing.clone();
                package.offerings.push(offering);
                package.install_date = package.install_date.max(install_date);
            }
            Entry::Aur(_) => {}
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;
