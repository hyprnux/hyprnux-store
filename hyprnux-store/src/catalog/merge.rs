//! The merge: pacman's packages ([`PackageRow`]s) joined with the AppStream
//! components that name them (`<pkgname>`), into [`Entry`]s. Each one is
//! either an [`App`] (a component, with the Offerings of its packages) or a
//! package no component holds, and each is classified
//! ([`classify`](super::classify::classify)).
//!
//! The join is on identifiers only (`docs/catalog-model.md`):
//!
//! - **One App per id.** The same id in two collections is one App: the
//!   first collection by name gives its fields, the packages of both are
//!   its Offerings. Within one collection, the first component of an id
//!   wins in the same way. Its cached icons keep that collection's origin
//!   (the folder they are in), never another's.
//! - **Folds.** An untyped component (no `type`, or `generic`) folds into
//!   the one application whose id or launchable its own desktop-id launchable
//!   names, when every package it names is one of that application's: it is
//!   the upstream metainfo of a desktop file the catalog describes twice
//!   (`org.birdfont.birdfont` and `birdfont.desktop`). It folds into one
//!   application only, never on a shared package alone, never when it names
//!   no package (it is dropped), and never into a component that is itself
//!   folded. The application keeps its id and every field it has; what it
//!   lacks is filled whole from the folded components in id order, and their
//!   ids are its aliases. When the application is dropped (see below) the
//!   components folded into it are dropped with it, and counted as dropped,
//!   never as folded.
//! - **A component whose packages are all gone** (none is offered or
//!   installed) is dropped and counted: a catalog may describe packages its
//!   repository no longer has.
//! - **Siblings.** A package two components name (an office suite's
//!   programs) is an Offering of both Apps, and each Offering names the
//!   other apps as its siblings.
//! - **The rest.** A package no kept component names is a package entry, of
//!   the kind its own facts give.
//!
//! What is not read yet (desktop files, a package's file list) is not
//! guessed: until it is, an installed package with no component that ships
//! a terminal launcher or programs in `/usr/bin` (htop, yt-dlp, xterm) sorts
//! as a system component.
//!
//! **License and date.** Each entry carries its [`License`] and the date it
//! was last built. Pacman's `%LICENSE%` is read first (the offered entry's,
//! else the installed one's) and classified by [`license`]; an App of
//! several packages shows the least free of theirs. Only when pacman gives
//! none does the component's `<project_license>` stand in, through the same
//! classifier. The date is the newest `%BUILDDATE%` of the entry's packages.
//!
//! The output is sorted by [`DocId`], so the same rows and collections in
//! any order give the same entries.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use super::appstream::{
    CachedIcons, Collection, Component, ComponentKind, DesktopId, Icon, IconName,
};
use super::classify::{classify, is_debug_package, AppStream, Reason, Signals, Source};
use super::community::{self, AurEntry};
use super::license::{self, License};
use super::search::DocId;
use super::swcatalog::CollectionName;
use super::{App, Kind, Listing, Localized, Offering, PackageKey, Status};
use crate::backend::pacman::index::PackageRow;
use crate::backend::pacman::syncdb::LicenseText;
use crate::backend::types::InstallReason;
use crate::ident::{AppId, PackageName};

/// An AppStream component and its packages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppEntry {
    pub app: App,
    pub reason: Reason,
    /// The component's AppStream type (a font, a driver...).
    pub component_kind: ComponentKind,
    /// The first stock icon the component names, when it names one.
    pub stock_icon: Option<IconName>,
    /// The component's cached icons, under its own collection's origin.
    pub cached_icons: Option<Arc<CachedIcons>>,
    /// The newest install date of its installed packages.
    pub install_date: Option<u64>,
    /// The least free license of its packages, else the component's.
    pub license: Option<License>,
    /// The newest build date of its packages, seconds since the epoch.
    pub updated_at: Option<u64>,
    /// The component's homepage and `vcs-browser`, as written: never shown,
    /// only compared to link the AUR's packages of the app
    /// ([`link`](super::link)).
    pub upstreams: Vec<String>,
    /// The ids its components' `<provides><id>` say the app was known by
    /// (every collection's, and the folded components'), sorted, each once:
    /// never shown, only compared to join Flathub's apps
    /// (`flatpak_link`, rule 4).
    pub provides: Vec<AppId>,
}

/// A package no component holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageEntry {
    /// Its package's Offering first; then the AUR package installed in its
    /// place, when [`link`](super::link) attached one. Never empty.
    pub offerings: Vec<Offering>,
    pub kind: Kind,
    pub reason: Reason,
    pub install_date: Option<u64>,
    pub license: Option<License>,
    pub updated_at: Option<u64>,
}

/// One thing the store lists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Entry {
    App(AppEntry),
    Package(PackageEntry),
    /// The AUR packages of one software, never from the merge: only the
    /// [`Community`](super::community::Community) builds them.
    Aur(AurEntry),
}

impl Entry {
    pub fn id(&self) -> DocId {
        match self {
            Self::App(entry) => DocId::App(entry.app.id().clone()),
            Self::Package(entry) => DocId::Package(entry.offering().key.clone()),
            Self::Aur(entry) => DocId::Package(entry.lead().offering.key.clone()),
        }
    }

    pub fn kind(&self) -> Kind {
        match self {
            Self::App(entry) => entry.app.kind(),
            Self::Package(entry) => entry.kind,
            Self::Aur(_) => community::classification().kind,
        }
    }

    pub fn reason(&self) -> Reason {
        match self {
            Self::App(entry) => entry.reason,
            Self::Package(entry) => entry.reason,
            Self::Aur(_) => community::classification().reason,
        }
    }

    pub fn install_date(&self) -> Option<u64> {
        match self {
            Self::App(entry) => entry.install_date,
            Self::Package(entry) => entry.install_date,
            Self::Aur(_) => None,
        }
    }

    pub fn license(&self) -> Option<&License> {
        match self {
            Self::App(entry) => entry.license.as_ref(),
            Self::Package(entry) => entry.license.as_ref(),
            Self::Aur(entry) => entry.license(),
        }
    }

    pub fn updated_at(&self) -> Option<u64> {
        match self {
            Self::App(entry) => entry.updated_at,
            Self::Package(entry) => entry.updated_at,
            Self::Aur(entry) => entry.updated_at(),
        }
    }

    /// Its Offerings: the App's, the one package's, or one per AUR
    /// variant.
    pub fn offerings(&self) -> &[Offering] {
        match self {
            Self::App(entry) => entry.app.offerings(),
            Self::Package(entry) => &entry.offerings,
            Self::Aur(entry) => entry.offerings(),
        }
    }
}

impl PackageEntry {
    /// Its own package's Offering.
    pub fn offering(&self) -> &Offering {
        &self.offerings[0]
    }
}

/// The merge's result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Merged {
    /// Sorted by [`Entry::id`].
    pub entries: Vec<Entry>,
    /// Components kept as Apps (after one App per id).
    pub components: usize,
    /// Components dropped: none of their packages is offered or installed.
    /// An untyped component folded into an application that is dropped is
    /// dropped with it, and counted here, not in [`folded`](Self::folded).
    pub dropped: usize,
    /// Components folded into an earlier one of the same id.
    pub duplicates: usize,
    /// Untyped components folded into the application their launchable
    /// names, that application being kept.
    pub folded: usize,
}

/// The packages of a row, as the merge needs them.
struct Package<'a> {
    row: &'a PackageRow,
    key: PackageKey,
}

/// One id's components, first one first.
struct Group<'a> {
    first: &'a Component,
    /// The first one's collection: its tree and origin are where its
    /// cached icons are.
    collection: &'a Collection,
    packages: Vec<PackageName>,
    /// The untyped components folded into this one, by id.
    folded: Vec<&'a Component>,
    /// What every component of the id provides (`<provides><id>`).
    provides: BTreeSet<AppId>,
}

/// Joins `rows` and the components of `collections` (see the module docs).
pub fn build<'a>(
    rows: &[PackageRow],
    collections: impl IntoIterator<Item = &'a (CollectionName, Collection)>,
) -> Merged {
    let packages: HashMap<&PackageName, Package> = rows
        .iter()
        .map(|row| {
            let key = PackageKey::Pacman {
                repo: row.offered.as_ref().map(|offered| offered.repo.clone()),
                name: row.name.clone(),
            };
            (&row.name, Package { row, key })
        })
        .collect();

    // Collections by name, so their order in the input does not matter.
    let mut collections: Vec<&(CollectionName, Collection)> = collections.into_iter().collect();
    collections.sort_by(|a, b| a.0.cmp(&b.0));

    let mut groups: BTreeMap<AppId, Group> = BTreeMap::new();
    let mut duplicates = 0;
    for (_, collection) in collections {
        for component in &collection.components {
            match groups.get_mut(&component.id) {
                Some(group) => {
                    duplicates += 1;
                    group.packages.extend(component.packages.iter().cloned());
                    group.provides.extend(component.provides.iter().cloned());
                }
                None => {
                    groups.insert(
                        component.id.clone(),
                        Group {
                            first: component,
                            collection,
                            packages: component.packages.clone(),
                            folded: Vec::new(),
                            provides: component.provides.iter().cloned().collect(),
                        },
                    );
                }
            }
        }
    }

    fold(&mut groups);

    // Each id's packages that exist, each once; an id with none is dropped,
    // and so is every component folded into it. The folds that count are the
    // ones into an application that stays, so the count says what is shown.
    let mut dropped = 0;
    let mut folded = 0;
    let mut kept: BTreeMap<AppId, (Group, Vec<&Package>)> = BTreeMap::new();
    for (id, group) in groups {
        let names: BTreeSet<&PackageName> = group.packages.iter().collect();
        let present: Vec<&Package> = names
            .into_iter()
            .filter_map(|name| packages.get(name))
            .collect();
        if present.is_empty() {
            dropped += 1 + group.folded.len();
        } else {
            folded += group.folded.len();
            kept.insert(id, (group, present));
        }
    }

    // Which apps hold each package, for the siblings.
    let mut holders: HashMap<&PackageName, Vec<&AppId>> = HashMap::new();
    for (id, (_, present)) in &kept {
        for package in present {
            holders.entry(&package.row.name).or_default().push(id);
        }
    }

    let mut entries = Vec::with_capacity(kept.len() + packages.len());
    for (id, (group, present)) in &kept {
        let (component, collection) = (group.first, group.collection);
        let listing = app_listing(component, &group.folded);
        let offerings = present
            .iter()
            .map(|package| {
                let mut offering = offering(package, listing.clone());
                offering.siblings = holders[&package.row.name]
                    .iter()
                    .filter(|other| **other != id)
                    .map(|other| (*other).clone())
                    .collect();
                offering
            })
            .collect();
        // Installed on purpose when one of its packages was.
        let reasons: Vec<InstallReason> = present
            .iter()
            .filter_map(|package| Some(package.row.installed.as_ref()?.reason))
            .collect();
        let installed = reasons
            .iter()
            .copied()
            .find(|reason| *reason == InstallReason::Explicit)
            .or(reasons.first().copied());
        let mut signals = Signals::new(Source::Pacman);
        signals.appstream = Some(AppStream {
            kind: component.kind,
            extends: Vec::new(),
        });
        signals.installed = installed;
        // An AppStream component is a catalog identity.
        signals.mapped = true;
        let classification = classify(&signals);
        let aliases = group.folded.iter().map(|folded| folded.id.clone());
        let app = App::new(id.clone(), aliases, classification.kind, offerings)
            .expect("each package once, at least one");
        entries.push(Entry::App(AppEntry {
            app,
            reason: classification.reason,
            component_kind: component.kind,
            stock_icon: component.icons.iter().find_map(|icon| match icon {
                Icon::Stock(name) => Some(name.clone()),
                _ => None,
            }),
            cached_icons: CachedIcons::of(
                collection.tree,
                collection.origin.as_ref(),
                &component.icons,
            )
            .map(Arc::new),
            install_date: present
                .iter()
                .filter_map(|package| package.row.installed.as_ref()?.install_date)
                .max(),
            license: present
                .iter()
                .filter_map(|package| package_license(package.row))
                .reduce(License::least_free)
                .or_else(|| {
                    let text = listing.license.as_deref()?;
                    license::classify([text])
                }),
            updated_at: present
                .iter()
                .filter_map(|package| package_updated_at(package.row))
                .max(),
            upstreams: [&component.urls.homepage, &component.urls.vcs_browser]
                .into_iter()
                .flatten()
                .map(|url| url.as_str().to_owned())
                .collect(),
            provides: group
                .provides
                .iter()
                .chain(group.folded.iter().flat_map(|folded| &folded.provides))
                .cloned()
                .collect::<BTreeSet<AppId>>()
                .into_iter()
                .collect(),
        }));
    }

    for package in packages.values() {
        if holders.contains_key(&package.row.name) {
            continue;
        }
        let mut signals = Signals::new(Source::Pacman);
        signals.installed = package.row.installed.as_ref().map(|i| i.reason);
        signals.debug_package = is_debug_package(package.row.name.as_str());
        // No component, editorial entry or other source's id names it.
        signals.mapped = false;
        let classification = classify(&signals);
        entries.push(Entry::Package(PackageEntry {
            offerings: vec![offering(package, package_listing(package.row))],
            kind: classification.kind,
            reason: classification.reason,
            install_date: package.row.installed.as_ref().and_then(|i| i.install_date),
            license: package_license(package.row),
            updated_at: package_updated_at(package.row),
        }));
    }

    entries.sort_by_key(Entry::id);
    Merged {
        entries,
        components: kept.len(),
        dropped,
        duplicates,
        folded,
    }
}

/// Folds each untyped group into the one application group its launchable
/// names (see the module docs). Only an application receives, so a fold
/// never chains; the candidates of a group are a set read from the groups as
/// they were, so the order they come in does not matter.
fn fold(groups: &mut BTreeMap<AppId, Group>) {
    // The applications each text names: an application's own id, and its
    // desktop-id launchables.
    let mut names: HashMap<&str, BTreeSet<&AppId>> = HashMap::new();
    for (id, group) in groups.iter() {
        if group.first.kind.is_application() {
            let launchables = group.first.launchables.iter().map(DesktopId::as_str);
            for text in std::iter::once(id.as_str()).chain(launchables) {
                names.entry(text).or_default().insert(id);
            }
        }
    }
    let folds: Vec<(AppId, AppId)> = groups
        .iter()
        // A component with no package is dropped, never folded.
        .filter(|(_, group)| {
            group.first.kind == ComponentKind::Generic && !group.packages.is_empty()
        })
        .filter_map(|(id, group)| {
            let mut candidates: BTreeSet<&AppId> = BTreeSet::new();
            for launchable in &group.first.launchables {
                for app in names.get(launchable.as_str()).into_iter().flatten() {
                    // Only the packages the application has: no Offering moves.
                    if group
                        .packages
                        .iter()
                        .all(|p| groups[*app].packages.contains(p))
                    {
                        candidates.insert(app);
                    }
                }
            }
            let mut candidates = candidates.into_iter();
            match (candidates.next(), candidates.next()) {
                (Some(app), None) => Some((id.clone(), app.clone())),
                _ => None,
            }
        })
        .collect();
    for (id, app) in folds {
        let group = groups.remove(&id).expect("a group folds once");
        groups
            .get_mut(&app)
            .expect("an application stays")
            .folded
            .push(group.first);
    }
}

/// The listing an application's Offerings carry: the component's own, and
/// each field it lacks filled whole from the first folded component that has
/// it (a field is never mixed across sources).
fn app_listing(component: &Component, folded: &[&Component]) -> Listing {
    let mut listing = component.listing();
    for other in folded.iter().map(|folded| folded.listing()) {
        if listing.name.is_empty() {
            listing.name = other.name;
        }
        if listing.summary.is_empty() {
            listing.summary = other.summary;
        }
        if listing.description.is_empty() {
            listing.description = other.description;
        }
        if listing.developer.is_empty() {
            listing.developer = other.developer;
        }
        if listing.license.is_none() {
            listing.license = other.license;
        }
        if listing.categories.is_empty() {
            listing.categories = other.categories;
        }
        if listing.keywords.is_empty() {
            listing.keywords = other.keywords;
        }
        if listing.screenshots.is_empty() {
            listing.screenshots = other.screenshots;
        }
        if listing.launchables.is_empty() {
            listing.launchables = other.launchables;
        }
    }
    listing
}

/// The Offering of one package. A version the repositories do not agree on
/// (see [`OfferedRow::version`](crate::backend::pacman::index::OfferedRow))
/// is empty for an available package and no offered version for an
/// installed one.
fn offering(package: &Package, listing: Listing) -> Offering {
    let row = package.row;
    let offered_version = row
        .offered
        .as_ref()
        .and_then(|offered| offered.version.as_ref())
        .map(|version| version.as_str().to_string());
    let status = match &row.installed {
        Some(installed) => Status::Installed {
            version: installed.version.as_str().to_string(),
            reason: installed.reason,
            offered: offered_version,
            update: installed.update,
        },
        None => Status::Available {
            version: offered_version.unwrap_or_default(),
        },
    };
    let mut offering = Offering::new(package.key.clone(), status, listing);
    offering.download_bytes = row.offered.as_ref().and_then(|o| o.download_bytes);
    offering
}

/// A package's license: the offered entry's `%LICENSE%`, else the installed
/// one's (a package no repository offers any more).
fn package_license(row: &PackageRow) -> Option<License> {
    let offered = row.offered.as_ref().map(|offered| &offered.licenses);
    let installed = row.installed.as_ref().map(|installed| &installed.licenses);
    let licenses = [offered, installed]
        .into_iter()
        .flatten()
        .find(|licenses| !licenses.is_empty())?;
    license::classify(licenses.iter().map(LicenseText::as_str))
}

/// When a package was built: the offered entry's `%BUILDDATE%`, else the
/// installed one's.
fn package_updated_at(row: &PackageRow) -> Option<u64> {
    let offered = row.offered.as_ref().and_then(|offered| offered.build_date);
    offered.or_else(|| row.installed.as_ref()?.build_date)
}

/// A package's own listing: its name, and its one-line description (the
/// repository's, else the installed one's).
fn package_listing(row: &PackageRow) -> Listing {
    let summary = row
        .offered
        .as_ref()
        .and_then(|offered| offered.summary.as_ref())
        .or_else(|| row.installed.as_ref()?.summary.as_ref())
        .map(|summary| summary.as_str().to_string())
        .filter(|summary| !summary.is_empty());
    Listing {
        name: Localized::untranslated(row.name.as_str().to_string()),
        summary: summary.map(Localized::untranslated).unwrap_or_default(),
        ..Listing::default()
    }
}

#[cfg(test)]
mod tests;
