//! The AUR's apps as catalog items: the [`Community`] list a snapshot
//! carries while the AUR is shown (`sources.aur.browse`, or
//! `sources.aur.enabled`), apart from its own items and search index.
//! Nothing in it is installed from here: its items offer no action on a card
//! (no pill), never reach the category or installed lists, and only a search
//! shows them (Advanced, or Basic with `sources.aur.enabled` on), after the
//! system's own results.
//!
//! Each item is one software: the packages of the archive that are its
//! variants (built here, the author's binary, the development version), one
//! AUR Offering each, tagged with its [`VariantKind`] ([`AurEntry`]). Which
//! packages group, and which variant an install takes, is [`variant`]'s
//! rule; a package nothing confirms as a variant is an item alone. The item
//! answers to each of its packages' ids and names. Its name, summary and
//! [`AurFacts`] are its first variant's (built here, else the binary, else
//! the development version); its kind is what the classifier gives an
//! unmapped AUR package ([`classification`]: an application,
//! [`Reason::UnmappedCommunityPackage`](super::classify::Reason)), its icon the generic one (the AUR
//! names none). Its text is untrusted and shown as plain text.
//!
//! An item whose variants [`link`](super::link) joins to a catalog app is
//! that app's community version: no card of its own, its page the app's.
//! Being joined is what maps it (the catalog app's component is its
//! identity), so the list's own items are the unmapped ones: the archive
//! names no AppStream, Flatpak or snap id and no editorial alias names an
//! AUR package.

pub mod variant;

use std::collections::{HashMap, HashSet};

use super::classify::{classify, Classification, Signals};
use super::license::{self, License};
use super::listing::ListQuery;
use super::merge::Entry;
use super::search::{Disclosure, DocId, SearchDoc, SearchIndex};
use super::snapshot::{Card, Item, ItemId, ItemSource};
use super::{Kind, Lang, Listing, Localized, Offering, PackageKey, Status};
use crate::aur::archive::{Archive, AurPackage};
use crate::ident::{PackageName, SourceId};

pub use variant::VariantKind;

/// What the AUR says of one package, for its page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AurFacts {
    /// The build that makes it.
    pub base: PackageName,
    pub votes: u64,
    /// The AUR's popularity, in thousandths.
    pub popularity_milli: u64,
    /// `None`: orphaned.
    pub maintainer: Option<String>,
    /// When it was flagged out of date, seconds since the epoch.
    pub out_of_date: Option<u64>,
    pub first_submitted: u64,
    /// When it last changed, seconds since the epoch.
    pub last_modified: u64,
    /// The upstream project's `http`/`https` address, shown as text.
    pub upstream: Option<String>,
}

/// The AUR packages of one item: one Offering per variant, each with its
/// kind and what the AUR says of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AurEntry {
    /// In [`VariantKind`] order, one per kind, never empty.
    offerings: Vec<Offering>,
    /// The kind and facts of each Offering, in the same order.
    variants: Vec<(VariantKind, AurFacts)>,
    /// The license of each Offering, in the same order.
    licenses: Vec<Option<License>>,
    /// The least free license of its packages.
    license: Option<License>,
    /// The newest change of its packages, seconds since the epoch.
    updated_at: Option<u64>,
}

/// One variant of an item, as a page, an install or its plan reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Variant<'a> {
    pub kind: VariantKind,
    pub offering: &'a Offering,
    pub facts: &'a AurFacts,
}

impl AurEntry {
    /// One group of [`variant::group`]: non-empty, in kind order.
    fn new(group: Vec<(VariantKind, AurPackage)>) -> Self {
        Self::of(group.into_iter().map(|(kind, package)| {
            let license = license::classify(package.licenses.iter().map(String::as_str));
            (kind, offering(&package), facts(package), license)
        }))
    }

    /// Variants in kind order, at most one per kind, at least one.
    fn of(parts: impl Iterator<Item = (VariantKind, Offering, AurFacts, Option<License>)>) -> Self {
        let mut entry = Self {
            offerings: Vec::new(),
            variants: Vec::new(),
            licenses: Vec::new(),
            license: None,
            updated_at: None,
        };
        for (kind, offering, facts, license) in parts {
            entry.license = match (entry.license.take(), license.clone()) {
                (Some(kept), Some(new)) => Some(kept.least_free(new)),
                (kept, new) => kept.or(new),
            };
            entry.updated_at = entry.updated_at.max(Some(facts.last_modified));
            entry.offerings.push(offering);
            entry.variants.push((kind, facts));
            entry.licenses.push(license);
        }
        debug_assert!(
            !entry.variants.is_empty() && entry.variants.windows(2).all(|w| w[0].0 < w[1].0)
        );
        entry
    }

    /// The variants of `entries` that `keep` keeps, as one entry: `None`
    /// when none is kept or two of them are of one kind (which of the two
    /// is meant is not guessed).
    pub fn joined<'a>(
        entries: impl IntoIterator<Item = &'a AurEntry>,
        keep: impl Fn(&Variant<'_>) -> bool,
    ) -> Option<Self> {
        let mut parts: Vec<(VariantKind, Offering, AurFacts, Option<License>)> = entries
            .into_iter()
            .flat_map(|entry| {
                entry
                    .variants()
                    .zip(&entry.licenses)
                    .filter(|(variant, _)| keep(variant))
                    .map(|(variant, license)| {
                        let facts = variant.facts.clone();
                        (
                            variant.kind,
                            variant.offering.clone(),
                            facts,
                            license.clone(),
                        )
                    })
            })
            .collect();
        parts.sort_by_key(|part| part.0);
        let distinct = parts.windows(2).all(|pair| pair[0].0 != pair[1].0);
        (!parts.is_empty() && distinct).then(|| Self::of(parts.into_iter()))
    }

    /// Never empty, in [`VariantKind`] order.
    pub fn offerings(&self) -> &[Offering] {
        &self.offerings
    }

    pub fn license(&self) -> Option<&License> {
        self.license.as_ref()
    }

    pub fn updated_at(&self) -> Option<u64> {
        self.updated_at
    }

    /// Its variants, in [`VariantKind`] order.
    pub fn variants(&self) -> impl Iterator<Item = Variant<'_>> {
        self.offerings
            .iter()
            .zip(&self.variants)
            .map(|(offering, (kind, facts))| Variant {
                kind: *kind,
                offering,
                facts,
            })
    }

    /// The variant of `kind`, if the item has one.
    pub fn variant(&self, kind: VariantKind) -> Option<Variant<'_>> {
        self.variants().find(|variant| variant.kind == kind)
    }

    /// The variant the page is named after: the first.
    pub fn lead(&self) -> Variant<'_> {
        self.variants().next().expect("an AUR entry has a variant")
    }

    /// Its search document: the first variant's name, description and
    /// keywords, every package's name, and the first variant's id.
    pub fn search_doc(&self) -> SearchDoc {
        let lead = self.lead().offering;
        let PackageKey::Aur { name } = &lead.key else {
            unreachable!("an AUR entry holds AUR packages")
        };
        let mut doc = SearchDoc::package(
            lead.key.clone(),
            name.clone(),
            lead.listing.summary.clone(),
            Kind::Application,
            false,
        );
        doc.packages = self
            .offerings
            .iter()
            .filter_map(|offering| match &offering.key {
                PackageKey::Aur { name } => Some(name.clone()),
                _ => None,
            })
            .collect();
        doc.keywords = lead.listing.keywords.clone();
        doc
    }
}

/// The AUR's apps, read from one archive in one language.
#[derive(Debug)]
pub struct Community {
    /// Sorted by id.
    pub items: Vec<Item>,
    /// Every package of an item answers to it, not only its first.
    pub by_id: HashMap<ItemId, usize>,
    pub search: SearchIndex,
    /// Entries the archive read dropped (malformed, out of bounds, past the
    /// cap).
    pub dropped: usize,
}

impl Community {
    /// The items of `archive`, and their index in `lang`.
    pub fn build(archive: Archive, lang: &Lang) -> Self {
        let dropped = archive.dropped + archive.over_cap;
        let mut packages = archive.packages;
        // A name given twice keeps its first entry.
        packages.sort_by(|a, b| a.name.cmp(&b.name));
        packages.dedup_by(|a, b| a.name == b.name);
        let items: Vec<Item> = variant::group(packages).into_iter().map(item).collect();
        let search = SearchIndex::build(
            items.iter().filter_map(|item| match &item.entry {
                Entry::Aur(entry) => Some(entry.search_doc()),
                _ => None,
            }),
            lang,
        );
        let by_id = items
            .iter()
            .enumerate()
            .flat_map(|(at, item)| {
                item.entry
                    .offerings()
                    .iter()
                    .map(move |offering| (DocId::Package(offering.key.clone()), at))
            })
            .collect();
        Self {
            items,
            by_id,
            search,
            dropped,
        }
    }

    /// The item `id` is, or holds as one of its variants. Its own facts
    /// are its first variant's: [`Self::package`] gives one package's.
    pub fn item(&self, id: &ItemId) -> Option<&Item> {
        self.by_id.get(id).map(|at| &self.items[*at])
    }

    /// The package `name` of the archive, whichever item holds it: its
    /// Offering (its version), its kind and what the AUR says of it.
    pub fn package(&self, name: &PackageName) -> Option<Variant<'_>> {
        let key = PackageKey::Aur { name: name.clone() };
        let Entry::Aur(entry) = &self.item(&DocId::Package(key.clone()))?.entry else {
            return None;
        };
        entry.variants().find(|variant| variant.offering.key == key)
    }

    /// The items `query` matches (an Advanced search: they are only shown
    /// there), in `list`'s sort and through its filters, as indexes into
    /// [`Self::items`], at most `limit`. The items of `joined` are left
    /// out: a catalog app's card stands for them.
    pub fn find(
        &self,
        query: &str,
        list: &ListQuery,
        limit: usize,
        joined: &HashSet<ItemId>,
    ) -> Vec<usize> {
        let results = self.search.search(query, Disclosure::Advanced, usize::MAX);
        let candidates: Vec<usize> = results
            .main
            .iter()
            .chain(&results.more)
            .filter_map(|hit| self.by_id.get(&hit.id).copied())
            .filter(|at| !joined.contains(&self.items[*at].id))
            .collect();
        let mut kept = list.apply(&self.items, &candidates).items;
        kept.truncate(limit);
        kept
    }
}

/// The Offering of one package: its name, description and keywords.
fn offering(package: &AurPackage) -> Offering {
    let listing = Listing {
        component: None,
        name: Localized::untranslated(package.name.to_string()),
        summary: match &package.description {
            Some(text) => Localized::untranslated(text.clone()),
            None => Localized::new(),
        },
        keywords: Localized::untranslated(package.keywords.clone()),
        ..Listing::default()
    };
    Offering::new(
        PackageKey::Aur {
            name: package.name.clone(),
        },
        Status::Available {
            version: package.version.clone(),
        },
        listing,
    )
}

fn facts(package: AurPackage) -> AurFacts {
    AurFacts {
        base: package.base,
        votes: package.votes,
        popularity_milli: (package.popularity * 1000.0).round() as u64,
        maintainer: package.maintainer,
        out_of_date: package.out_of_date,
        first_submitted: package.first_submitted,
        last_modified: package.last_modified,
        upstream: package.upstream,
    }
}

/// The kind of an item of the list, by the classifier's rules: an AUR
/// package no catalog identity maps, not installed.
pub fn classification() -> Classification {
    classify(&Signals::community(false))
}

/// The item of one group of [`variant::group`].
fn item(group: Vec<(VariantKind, AurPackage)>) -> Item {
    let (_, first) = &group[0];
    let name = first.name.to_string();
    let summary = first.description.clone().unwrap_or_default();
    let entry = AurEntry::new(group);
    let lead = entry.lead();
    let Classification { kind, reason } = classification();
    Item {
        id: DocId::Package(lead.offering.key.clone()),
        kind,
        reason,
        name,
        summary,
        developer: None,
        description: Vec::new(),
        screenshots: Vec::new(),
        stock_icon: None,
        cached_icons: None,
        categories: Vec::new(),
        card: Card::Install,
        system_group: None,
        installed: false,
        install_date: None,
        license: entry.license.clone(),
        updated_at: entry.updated_at,
        sources: vec![ItemSource {
            source: SourceId::Aur,
            repos: Vec::new(),
        }],
        size_bytes: None,
        endorsement: None,
        launch: None,
        aur: Some(Box::new(lead.facts.clone())),
        entry: Entry::Aur(entry),
    }
}

#[cfg(test)]
mod tests;
