//! The catalog as the screens read it: one [`Snapshot`] per language, built
//! off the UI thread from the merge ([`super::merge`]) and shared read-only
//! behind an `Arc`. It holds every item with its text already chosen for
//! the language, the lists the screens show (installed apps, tools and
//! system components by group, each category, the recently installed) and
//! the search index.
//!
//! [`spawn`] runs the builder: one thread that builds a first snapshot,
//! then a new one each time the pacman index is published again (its
//! inotify watcher), the language changes ([`SnapshotHandle::set_language`]),
//! the cache's AppStream tree is swapped or the editorial file changes (a
//! [`NameWatch`] each).
//! It sleeps on the index's condition variable in between, with no timer.
//! It ends when its listener is gone (the send answers `false`) or the
//! handle is dropped.
//!
//! The AppStream data ([`AppStreamSource`]) is read again when the language
//! changes, or when what it stands on does (the system package's version,
//! the cache's tree: [`Basis`]), looked at each time the index is
//! published or the tree's watch wakes the builder. A wake that changed
//! none of the three (a folder of the tree's path appearing) builds
//! nothing. The editorial file ([`EditorialSource`]) is opened again at
//! each pass, and read again when its `fstat` stamp or state changed; a
//! pass where it is the same file builds nothing for it.
//!
//! While the AUR is shown (`sources.aur.browse` or `sources.aur.enabled`,
//! as `EffectiveConfig::aur_shown` says: [`SnapshotHandle::set_browse`]), the
//! AUR's archive ([`AurSource`]) is read the same way: followed by a
//! [`NameWatch`] on its name, read again when its `fstat` stamp or the
//! language changed, and built into the snapshot's [`Community`], shared by
//! the snapshots that follow until it changes. Off, none is read or kept.
//! While `sources.aur.enabled` is on too ([`SnapshotHandle::set_link`]),
//! its packages that are another version of a catalog app are joined to
//! that app ([`link`]): one card, one page, a choice of version.
//!
//! With `net`, while the person's Flatpak AppStream data is read
//! ([`SnapshotHandle::set_flatpak`]), its apps are joined the same way
//! (`flatpak_link`) after the merge and before the index, within
//! the bytes the catalog may keep (`budget`). The data is read
//! again when its `active` links are swapped (inotify, no timer), the
//! language changes, or the source does; the apps installed
//! ([`SnapshotHandle::set_flatpak_apps`]) only build again.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;

use serde::Serialize;

use super::appstream::{CachedIcons, ComponentKind, IconName};
use super::budget::{index_estimate, index_reserve, RetainedBudget, MAX_RETAINED_BYTES};
use super::categories::{self, Category};
use super::classify::Reason;
use super::community::{AurEntry, AurFacts, Community};
use super::editorial::{self, Editorial, EditorialSource, Marks, ShowcaseGap};
#[cfg(feature = "net")]
use super::flatpak_link::{self, FlatpakInput};
#[cfg(feature = "net")]
use super::flatpak_source::{FlatpakAppStream, FlatpakCatalog};
use super::launch::{self, SystemLaunchers};
use super::license::License;
use super::link::{self, Links};
use super::listing::{self, ListQuery};
use super::merge::{self, Entry, Merged};
use super::search::{DocId, SearchDoc, SearchIndex};
use super::source::{self, AppStreamSource, Basis};
#[cfg(feature = "net")]
use super::suggest::Suggestions;
use super::swcatalog::{State, SwCatalog};
use super::watch::NameWatch;
use super::{Block, Kind, Lang, Listing, Localized, Offering, PackageKey, Shot, Status};
use crate::aur::cache::Stamp;
use crate::aur::{AurSource, Change};
#[cfg(feature = "net")]
use crate::backend::flatpak::{SystemApp, UserApp};
use crate::backend::pacman::backend::{CatalogChanges, PacmanBackend};
use crate::backend::pacman::index::PackageRow;
use crate::ident::{PackageName, RepoName, SourceId};
use crate::process::LaunchTarget;
use crate::search_text;

/// An item's identity: an app id, or a package no app holds.
pub type ItemId = DocId;

/// The most items in [`Snapshot::recent`].
pub const MAX_RECENT: usize = 12;

/// What an item's card offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Card {
    Install,
    Open,
    /// Installed, and the source updates it with what waits: the Updates
    /// screen lists it.
    Update,
}

/// What Hyprnux says of an item, drawn in one slot on its card and its
/// page. Only the editorial data sets it ([`editorial::apply`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Endorsement {
    /// « Choix de Hyprnux »: the team recommends the app, and promises
    /// nothing more. A seal, if there is ever one, is a variant of its own
    /// and takes the same slot.
    Pick,
}

/// The groups of « Composants du système » / "System components".
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum SystemGroup {
    Fonts,
    Drivers,
    Runtimes,
    /// Libraries and developer tools: split out of [`Other`](Self::Other).
    LibrariesAndTools,
    Other,
}

impl SystemGroup {
    pub const ALL: [SystemGroup; 5] = [
        Self::Fonts,
        Self::Drivers,
        Self::Runtimes,
        Self::LibrariesAndTools,
        Self::Other,
    ];
}

/// The package names that put a package with no component in a group,
/// until file lists are read.
struct GroupNames {
    group: SystemGroup,
    prefixes: &'static [&'static str],
    suffixes: &'static [&'static str],
    exact: &'static [&'static str],
    /// Names that match a prefix above but belong elsewhere.
    except: &'static [&'static str],
}

const GROUP_NAMES: &[GroupNames] = &[
    GroupNames {
        group: SystemGroup::Fonts,
        prefixes: &["ttf-", "otf-", "woff-", "woff2-", "fonts-"],
        suffixes: &["-fonts", "-font"],
        exact: &[],
        except: &[],
    },
    GroupNames {
        group: SystemGroup::Drivers,
        prefixes: &[
            "xf86-video-",
            "xf86-input-",
            "nvidia",
            "vulkan-intel",
            "vulkan-radeon",
            "vulkan-nouveau",
            "mesa",
        ],
        suffixes: &["-firmware", "-ucode", "-driver", "-drivers"],
        exact: &[],
        except: &[],
    },
    GroupNames {
        group: SystemGroup::Runtimes,
        prefixes: &[
            "jre",
            "jdk",
            "java-runtime",
            "dotnet-runtime",
            "nodejs-lts-",
            "wine-",
            "electron",
        ],
        suffixes: &[],
        exact: &[
            "python", "ruby", "perl", "lua", "nodejs", "mono", "wine", "php",
        ],
        except: &[],
    },
    GroupNames {
        group: SystemGroup::LibrariesAndTools,
        prefixes: &["lib"],
        suffixes: &["-libs", "-lib", "-headers", "-devel"],
        exact: &[
            "gcc",
            "clang",
            "llvm",
            "make",
            "cmake",
            "meson",
            "ninja",
            "autoconf",
            "automake",
            "binutils",
            "pkgconf",
            "bison",
            "flex",
            "m4",
            "patch",
            "gdb",
            "strace",
            "rust",
            "go",
            "git",
            "base-devel",
            "linux-api-headers",
        ],
        except: &["libreoffice"],
    },
];

fn group_of(kind: Option<ComponentKind>, package_names: &[&str]) -> SystemGroup {
    match kind {
        Some(ComponentKind::Font) => return SystemGroup::Fonts,
        Some(ComponentKind::Driver | ComponentKind::Firmware) => return SystemGroup::Drivers,
        Some(ComponentKind::Runtime) => return SystemGroup::Runtimes,
        _ => {}
    }
    for names in GROUP_NAMES {
        let matches = |name: &str| {
            (names.prefixes.iter().any(|p| name.starts_with(p))
                || names.suffixes.iter().any(|s| name.ends_with(s))
                || names.exact.contains(&name))
                && !names.except.iter().any(|e| name.starts_with(e))
        };
        if package_names.iter().any(|name| matches(name)) {
            return names.group;
        }
    }
    SystemGroup::Other
}

/// Where an item can be had from: one per source that offers it, with the
/// repositories it comes from (only pacman has them).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemSource {
    pub source: SourceId,
    /// In `RepoName` order, each once; empty for a source with no
    /// repositories.
    pub repos: Vec<RepoName>,
}

/// One thing the store lists, with its text in the snapshot's language.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub id: ItemId,
    pub kind: Kind,
    pub reason: Reason,
    pub name: String,
    pub summary: String,
    pub developer: Option<String>,
    pub description: Vec<Block>,
    /// Its screenshots, as a source names them ([`richest`]).
    pub screenshots: Vec<Shot>,
    pub stock_icon: Option<IconName>,
    /// The catalog's own icons, for an app the icon theme has no file for
    /// (one that is not installed).
    pub cached_icons: Option<Arc<CachedIcons>>,
    /// In grid order; none for a package with no component.
    pub categories: Vec<Category>,
    pub card: Card,
    /// For a system component only.
    pub system_group: Option<SystemGroup>,
    pub installed: bool,
    pub install_date: Option<u64>,
    /// What its license entries say, classified; `None` when no source gave
    /// one. Only pacman's `%LICENSE%` and the AppStream `<project_license>`
    /// are read so far.
    pub license: Option<License>,
    /// When its packages were last built (the newest one), seconds since
    /// the epoch.
    pub updated_at: Option<u64>,
    /// The sources that offer it, in the default source order; none for an
    /// item that is only installed. With pacman alone it is one entry.
    pub sources: Vec<ItemSource>,
    /// What the item takes on disk, summed over its packages, when known.
    pub size_bytes: Option<u64>,
    /// What Hyprnux says of it; `None` for almost every item.
    pub endorsement: Option<Endorsement>,
    /// What the AUR says of it (of its first variant; each variant's own is
    /// in its [`Entry::Aur`]): only for an item of the [`Community`].
    pub aur: Option<Box<AurFacts>>,
    /// What « Ouvrir » starts, for an installed app that has something to
    /// open ([`launch`]); `None` for every other item, and for every item of
    /// a snapshot [`Snapshot::with_launchers`] was not applied to.
    pub launch: Option<LaunchTarget>,
    /// The merge's entry: its Offerings, for the pages that act on them.
    pub entry: Entry,
}

impl Item {
    /// An app of the AUR's: its card has no pill, and it installs through
    /// the AUR flow only, with `sources.aur.enabled` on.
    pub fn is_community(&self) -> bool {
        self.aur.is_some()
    }
}

/// The installed items, as Installées / "Installed" lists them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Installed {
    pub apps: Vec<usize>,
    pub tools: Vec<usize>,
    pub system: BTreeMap<SystemGroup, Vec<usize>>,
}

/// Totals, for `--check-catalog` and Advanced: numbers only.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Counts {
    /// pacman's package names (offered or installed).
    pub packages: usize,
    pub items: usize,
    pub apps: usize,
    pub tools: usize,
    pub system: usize,
    pub installed_apps: usize,
    pub installed_tools: usize,
    pub installed_system: usize,
    pub updates: usize,
    /// Components kept as apps, after one app per id.
    pub components: usize,
    pub components_dropped: usize,
    pub components_duplicate: usize,
    /// Untyped components folded into the application their launchable
    /// names, when that application is kept: one folded into a dropped
    /// application is in `components_dropped`.
    pub components_folded: usize,
    pub collections: usize,
    pub collections_unread: usize,
    pub search_docs: usize,
    pub search_skipped: usize,
    /// Flatpak offers joined to a catalog app.
    #[cfg(feature = "net")]
    pub flatpak_joined: usize,
    /// Flatpak offers shown as apps of their own.
    #[cfg(feature = "net")]
    pub flatpak_alone: usize,
    /// Flatpak apps and catalog apps whose id is twice on one side: joined
    /// to nothing.
    #[cfg(feature = "net")]
    pub flatpak_ambiguous: usize,
    /// Flatpak offers left out for the budget.
    #[cfg(feature = "net")]
    pub flatpak_left_out: usize,
    /// Pairs of a Flathub app and a catalog app that may be one app by name
    /// and upstream: suggested in Advanced, never merged.
    #[cfg(feature = "net")]
    pub suggestions: usize,
}

/// The catalog in one language, read-only. Every list holds indexes into
/// [`items`](Self::items), sorted by name (folded) then id, except
/// [`recent`](Self::recent), newest first.
pub struct Snapshot {
    pub lang: Lang,
    /// The pacman index generation it was built from.
    pub generation: u64,
    /// Sorted by id.
    pub items: Vec<Item>,
    /// Every id an item answers to: its own, and an app's aliases (the ids of
    /// the components folded into it), each only where no item has it as its
    /// own. Built by [`index_ids`].
    pub by_id: HashMap<ItemId, usize>,
    pub installed: Installed,
    /// Apps and tools of each category, by [`Category::index`].
    pub by_category: [Vec<usize>; Category::ALL.len()],
    /// Installed apps and tools, last installed first, at most
    /// [`MAX_RECENT`].
    pub recent: Vec<usize>,
    pub search: SearchIndex,
    /// What the AppStream folder was.
    pub appstream: State,
    /// Why pacman's packages are not there: the index failed to build (a
    /// fixed word); the snapshot then holds no package.
    pub index_error: Option<&'static str>,
    /// The pacman repositories whose `SigLevel` makes pacman refuse a
    /// package that a fully trusted key did not sign. Empty until the
    /// builder sets it, and when the level is unknown: the app page then
    /// says nothing about signatures.
    pub verified_repos: BTreeSet<RepoName>,
    /// The editorial shelves and what matched; the picks are on their
    /// items.
    pub editorial: Marks,
    /// Why the editorial data may leave Discover's showcase empty, which
    /// Discover says while it is. `None` until the builder sets it
    /// ([`Self::with_lists_missing`]).
    pub showcase_gap: Option<ShowcaseGap>,
    pub counts: Counts,
    /// The AUR's apps, while the AUR is shown and an archive is
    /// kept: apart from [`items`](Self::items), found by an Advanced search
    /// and by [`item`](Self::item) only.
    pub community: Option<Arc<Community>>,
    /// The community versions joined to items; none unless the build was
    /// given the AUR to link.
    pub links: Links,
    /// Whether the builder refused the AUR archive kept: read and refused
    /// whole, or one it would not open (a link, not the user's, open to
    /// others). No AUR app shows until another archive is kept.
    pub aur_refused: bool,
    /// Whether `base-devel`, which every AUR build needs, is installed, as
    /// pacman's rows say; `None` when no row names it (nothing is claimed).
    pub build_tools_installed: Option<bool>,
    /// The apps that may be one app with another by name and upstream:
    /// Advanced's line on their pages, never merged.
    #[cfg(feature = "net")]
    pub suggestions: Suggestions,
}

/// Counts only: a snapshot's items are the person's packages, never logged.
impl fmt::Debug for Snapshot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Snapshot")
            .field("lang", &self.lang)
            .field("generation", &self.generation)
            .field("counts", &self.counts)
            .finish_non_exhaustive()
    }
}

impl Snapshot {
    /// The snapshot of `rows` and the collections of `catalog`, in `lang`,
    /// with no editorial data.
    pub fn build(
        rows: &[PackageRow],
        catalog: &SwCatalog,
        lang: &Lang,
        generation: u64,
        index_error: Option<&'static str>,
    ) -> Self {
        Self::build_with(
            rows,
            catalog,
            &Editorial::empty(),
            lang,
            generation,
            index_error,
            None,
        )
    }

    /// [`build`](Self::build), with `editorial` marked on the items: after
    /// [`index_ids`], so an entry resolves as [`item`](Self::item) does, and
    /// before the search docs, so a pick's boost is in the index. With
    /// `aur`, its apps are shown ([`community`](Self::community)) and joined
    /// to the items they are another version of ([`link`]), before the
    /// lists and the search are built. No Flatpak app is joined: see
    /// [`build_full`](Self::build_full).
    pub fn build_with(
        rows: &[PackageRow],
        catalog: &SwCatalog,
        editorial: &Editorial,
        lang: &Lang,
        generation: u64,
        index_error: Option<&'static str>,
        aur: Option<&Arc<Community>>,
    ) -> Self {
        let mut budget = RetainedBudget::new(MAX_RETAINED_BYTES);
        // An argument cannot carry a `#[cfg]`: the call is written twice.
        #[cfg(feature = "net")]
        {
            Self::build_full(
                rows,
                catalog,
                editorial,
                lang,
                generation,
                index_error,
                aur,
                None,
                &mut budget,
            )
        }
        #[cfg(not(feature = "net"))]
        {
            Self::build_full(
                rows,
                catalog,
                editorial,
                lang,
                generation,
                index_error,
                aur,
                &mut budget,
            )
        }
    }

    /// [`build_with`](Self::build_with), with the Flatpak remotes' apps
    /// (`flatpak`) joined to the catalog's (`catalog::flatpak_link`), and
    /// every component kept taken from `budget`: the search index's share of
    /// each item, then each Flatpak offer's own. What does not fit is left
    /// out (counted in `Counts::flatpak_left_out`), never built.
    #[allow(clippy::too_many_arguments)]
    pub fn build_full(
        rows: &[PackageRow],
        catalog: &SwCatalog,
        editorial: &Editorial,
        lang: &Lang,
        generation: u64,
        index_error: Option<&'static str>,
        aur: Option<&Arc<Community>>,
        #[cfg(feature = "net")] flatpak: Option<&FlatpakInput<'_>>,
        budget: &mut RetainedBudget,
    ) -> Self {
        let Merged {
            mut entries,
            components,
            dropped,
            duplicates,
            folded,
        } = merge::build(rows, &catalog.collections);
        let links = aur.map_or_else(Links::default, |community| {
            link::link(&mut entries, rows, community)
        });
        // The search index's share of what the catalog has: counted before
        // the Flatpak offers take theirs (`budget::index_estimate`, one place
        // for the bytes per document), and never past what is left. The
        // Flatpak collections were read before this, so what this share is
        // counted from was held back from that read (`FlatpakRead`, with
        // `budget::index_reserve`): the read could not take it.
        let held = index_estimate(entries.len()).min(budget.left());
        let _ = budget.take(held);
        #[cfg(feature = "net")]
        let flatpak_counts = join_flatpak(&mut entries, catalog, flatpak, lang, budget);
        #[cfg(feature = "net")]
        let suggestions = Suggestions::of(&entries);

        let sizes: HashMap<&str, u64> = rows
            .iter()
            .filter_map(|row| {
                let bytes = row
                    .installed
                    .as_ref()
                    .and_then(|installed| installed.installed_bytes)
                    .or_else(|| row.offered.as_ref()?.installed_bytes)?;
                Some((row.name.as_str(), bytes))
            })
            .collect();
        let mut items: Vec<Item> = entries
            .into_iter()
            .map(|entry| item(entry, lang, &sizes))
            .collect();
        items.sort_by(|a, b| a.id.cmp(&b.id));
        for item in &mut items {
            let linked = links.by_item.contains_key(&item.id);
            if linked
                && !item
                    .sources
                    .iter()
                    .any(|offer| offer.source == SourceId::Aur)
            {
                item.sources.push(ItemSource {
                    source: SourceId::Aur,
                    repos: Vec::new(),
                });
            }
        }
        let mut by_id = index_ids(&items);
        for (alias, to) in links.aliases() {
            if let Some(at) = by_id.get(to).copied() {
                by_id.entry(alias).or_insert(at);
            }
        }
        let marks = editorial::apply(editorial, &mut items, &by_id, rows);
        // The ranking does not hang on the docs' order (ties go by name).
        let search = SearchIndex::build(
            items
                .iter()
                .map(|item| search_doc(item, links.by_item.get(&item.id))),
            lang,
        );

        let sort_keys: Vec<String> = items
            .iter()
            .map(|item| search_text::fold(&item.name))
            .collect();
        let by_name = |list: &mut Vec<usize>| {
            list.sort_by(|a, b| {
                sort_keys[*a]
                    .cmp(&sort_keys[*b])
                    .then_with(|| items[*a].id.cmp(&items[*b].id))
            });
        };

        let mut installed = Installed::default();
        let mut by_category: [Vec<usize>; Category::ALL.len()] = Default::default();
        let mut recent = Vec::new();
        let mut counts = Counts {
            packages: rows.len(),
            items: items.len(),
            components,
            components_dropped: dropped,
            components_duplicate: duplicates,
            components_folded: folded,
            collections: catalog.collections.len(),
            collections_unread: catalog.unread.len(),
            search_docs: search.len(),
            search_skipped: search.skipped(),
            ..Counts::default()
        };
        #[cfg(feature = "net")]
        {
            counts.flatpak_joined = flatpak_counts.joined;
            counts.flatpak_alone = flatpak_counts.alone;
            counts.flatpak_ambiguous = flatpak_counts.ambiguous;
            counts.flatpak_left_out = flatpak_counts.left_out;
            counts.suggestions = suggestions.len();
        }
        for (at, item) in items.iter().enumerate() {
            match item.kind {
                Kind::Application => counts.apps += 1,
                Kind::Tool => counts.tools += 1,
                Kind::System => counts.system += 1,
            }
            if item.card == Card::Update {
                counts.updates += 1;
            }
            if !item.kind.is_system() {
                for category in &item.categories {
                    by_category[category.index()].push(at);
                }
            }
            if !item.installed {
                continue;
            }
            match (item.kind, item.system_group) {
                (Kind::Application, _) => installed.apps.push(at),
                (Kind::Tool, _) => installed.tools.push(at),
                (Kind::System, group) => installed
                    .system
                    .entry(group.unwrap_or(SystemGroup::Other))
                    .or_default()
                    .push(at),
            }
            if !item.kind.is_system() && item.install_date.is_some() {
                recent.push(at);
            }
        }
        counts.installed_apps = installed.apps.len();
        counts.installed_tools = installed.tools.len();
        counts.installed_system = installed.system.values().map(Vec::len).sum();

        by_name(&mut installed.apps);
        by_name(&mut installed.tools);
        installed.system.values_mut().for_each(&by_name);
        by_category.iter_mut().for_each(&by_name);
        by_name(&mut recent);
        // Stable: the same date keeps name order.
        recent.sort_by_key(|at| std::cmp::Reverse(items[*at].install_date));
        recent.truncate(MAX_RECENT);

        Self {
            lang: lang.clone(),
            generation,
            items,
            by_id,
            installed,
            by_category,
            recent,
            search,
            appstream: catalog.state.clone(),
            index_error,
            verified_repos: BTreeSet::new(),
            editorial: marks,
            showcase_gap: None,
            counts,
            community: aur.cloned(),
            links,
            aur_refused: false,
            build_tools_installed: build_tools_installed(rows),
            #[cfg(feature = "net")]
            suggestions,
        }
    }

    /// The same snapshot, with what « Ouvrir » starts chosen for each
    /// installed app of the catalog ([`launch::resolve`]): reads the
    /// packages' file lists and launcher files through `files`, so it runs
    /// where the snapshot is built, never on the UI thread.
    pub fn with_launchers(mut self, files: &dyn launch::Launchers) -> Self {
        for item in &mut self.items {
            if item.card == Card::Open && !item.kind.is_system() {
                let target = launch::resolve(item.entry.offerings(), files);
                item.launch = target;
            }
        }
        self
    }

    /// The same snapshot, knowing whether the AUR archive kept was refused
    /// (see [`Self::aur_refused`]).
    pub fn with_aur_refused(mut self, refused: bool) -> Self {
        self.aur_refused = refused;
        self
    }

    /// The same snapshot, knowing whether `base-devel` is installed (see
    /// [`Self::build_tools_installed`]).
    #[cfg(test)]
    pub fn with_build_tools(mut self, installed: Option<bool>) -> Self {
        self.build_tools_installed = installed;
        self
    }

    /// The same snapshot, with the AUR's apps (`None`: none shown), joined
    /// to no item.
    pub fn with_community(mut self, community: Option<Arc<Community>>) -> Self {
        self.community = community;
        self
    }

    /// The same snapshot, knowing which repositories' packages are only
    /// installed when verified (see [`Self::verified_repos`]).
    pub fn with_verified_repos(mut self, repos: impl IntoIterator<Item = RepoName>) -> Self {
        self.verified_repos = repos.into_iter().collect();
        self
    }

    /// The same snapshot, knowing whether a repository of pacman's order
    /// has no list on this computer: sets [`Self::showcase_gap`] from its
    /// marks ([`ShowcaseGap::of`]).
    pub fn with_lists_missing(mut self, lists_missing: bool) -> Self {
        self.showcase_gap = ShowcaseGap::of(lists_missing, &self.editorial);
        self
    }

    /// Whether the AppStream data gave any app its details: the folder was
    /// read and held at least one component we kept. An existing folder with
    /// nothing in it is as good as a missing one.
    pub fn has_app_details(&self) -> bool {
        matches!(self.appstream, State::Present) && self.counts.components > 0
    }

    /// Whether any item is a Hyprnux pick: the toolbar's « Choix de
    /// Hyprnux » filter is offered only then.
    pub fn has_picks(&self) -> bool {
        self.items.iter().any(|item| item.endorsement.is_some())
    }

    /// `query` applied to `candidates` (indexes into [`Self::items`]): the one
    /// way a screen gets a [`listing::Listing`], so that
    /// [`listing::Counts::picks_offered`], which only the snapshot knows, is
    /// never left to the caller.
    pub fn list(&self, query: &ListQuery, candidates: &[usize]) -> listing::Listing {
        let mut listing = query.apply(&self.items, candidates);
        listing.counts.picks_offered = self.has_picks();
        listing
    }

    /// The item `id` is, or is an alias of; else the AUR's app of that id,
    /// while they are shown.
    pub fn item(&self, id: &ItemId) -> Option<&Item> {
        self.by_id
            .get(id)
            .map(|at| &self.items[*at])
            .or_else(|| self.community.as_ref()?.item(id))
    }

    /// The AUR packages `item` installs from: a community item's own, or
    /// the community version joined to a catalog item.
    pub fn aur_entry<'a>(&'a self, item: &'a Item) -> Option<&'a AurEntry> {
        match &item.entry {
            Entry::Aur(entry) => Some(entry),
            _ => self.links.by_item.get(&item.id),
        }
    }
}

/// Whether `base-devel` is installed among pacman's `rows`; `None` when no
/// row names it.
fn build_tools_installed(rows: &[PackageRow]) -> Option<bool> {
    rows.iter()
        .find(|row| row.name.as_str() == crate::aur::recipe::BASE_DEVEL)
        .map(|row| row.installed.is_some())
}

/// What a Flatpak join did, for [`Counts`].
#[cfg(feature = "net")]
#[derive(Debug, Default)]
struct FlatpakCounts {
    joined: usize,
    alone: usize,
    ambiguous: usize,
    left_out: usize,
}

/// Joins the Flatpak offers of `input` to `entries` (the merge's) within
/// `budget`: after the merge and before the index, so the index holds them
/// and the budget has counted them. The offers are cut to the budget while
/// they still borrow the read's components, and only what stays is copied
/// into `entries` (`flatpak_link::within`, then `apply`): the order is what
/// keeps a build from holding a second copy of a collection that does not fit.
#[cfg(feature = "net")]
fn join_flatpak(
    entries: &mut Vec<Entry>,
    catalog: &SwCatalog,
    input: Option<&FlatpakInput<'_>>,
    lang: &Lang,
    budget: &mut RetainedBudget,
) -> FlatpakCounts {
    let Some(input) = input else {
        return FlatpakCounts::default();
    };
    let linked = {
        let apps: Vec<&merge::AppEntry> = entries
            .iter()
            .filter_map(|entry| match entry {
                Entry::App(app) => Some(app),
                _ => None,
            })
            .collect();
        let launchables = flatpak_link::catalog_launchables(
            catalog.collections.iter().map(|(_, collection)| collection),
        );
        flatpak_link::link(
            &apps,
            &launchables,
            input.catalog,
            input.installed,
            input.system,
        )
    };
    // Once per build: how many each rule joined.
    eprintln!("{}", linked.log_line());
    let (linked, left_out) = flatpak_link::within(budget, lang, linked);
    let counts = FlatpakCounts {
        joined: linked.fused.len(),
        alone: linked.alone.len(),
        ambiguous: linked.ambiguous,
        left_out,
    };
    flatpak_link::apply(entries, linked);
    counts
}

/// The indexes of `items` by every id they answer to. The canonical ids come
/// first; an app's alias is then added only to a free slot, so an alias never
/// shadows an item's own id, and the first item by id keeps one two apps claim.
fn index_ids(items: &[Item]) -> HashMap<ItemId, usize> {
    let mut by_id: HashMap<ItemId, usize> = items
        .iter()
        .enumerate()
        .map(|(at, item)| (item.id.clone(), at))
        .collect();
    for (at, item) in items.iter().enumerate() {
        if let Entry::App(app) = &item.entry {
            for alias in app.app.aliases() {
                by_id.entry(DocId::App(alias.clone())).or_insert(at);
            }
        }
    }
    by_id
}

/// What the card offers for these Offerings: Update when the source updates
/// one installed with what waits (its own rule, the one the Updates screen
/// lists by: [`Status::Installed`]'s `update`), Open when one is installed,
/// else Install.
pub fn card(offerings: &[Offering]) -> Card {
    let mut card = Card::Install;
    for offering in offerings {
        if let Status::Installed { update, .. } = &offering.status {
            if *update {
                return Card::Update;
            }
            card = Card::Open;
        }
    }
    card
}

/// What a page says of an app from all its sources.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Richest {
    pub description: Vec<Block>,
    pub developer: Option<String>,
    pub screenshots: Vec<Shot>,
}

/// The richest text `offerings` give in `lang`, the main offering first: an
/// app that Arch and Flathub both offer shows Flathub's longer description
/// and its screenshots when Arch has none. The description is the one in
/// the person's language ([`Localized::speaks`]) before one in another,
/// then the longest; a tie keeps the earlier offering. The publisher and
/// the screenshots are the earliest offering's that has some. Text stays
/// as each source wrote it: nothing is mixed within one field.
pub fn richest(offerings: &[Offering], lang: &Lang) -> Richest {
    let mut description: Option<((bool, usize), &Vec<Block>)> = None;
    for listing in offerings.iter().map(|offering| &offering.listing) {
        let Some(blocks) = listing.description.get(lang) else {
            continue;
        };
        let score = (listing.description.speaks(lang), text_len(blocks));
        if score.1 > 0 && description.is_none_or(|(best, _)| score > best) {
            description = Some((score, blocks));
        }
    }
    Richest {
        description: description
            .map(|(_, blocks)| blocks.clone())
            .unwrap_or_default(),
        developer: offerings.iter().find_map(|offering| {
            offering
                .listing
                .developer
                .get(lang)
                .filter(|name| !name.is_empty())
                .cloned()
        }),
        screenshots: offerings
            .iter()
            .map(|offering| &offering.listing.screenshots)
            .find(|shots| !shots.is_empty())
            .cloned()
            .unwrap_or_default(),
    }
}

/// How many characters a description's text holds.
fn text_len(blocks: &[Block]) -> usize {
    let len = |text: &String| text.chars().count();
    blocks
        .iter()
        .map(|block| match block {
            Block::Paragraph(text) => len(text),
            Block::Bullets(items) | Block::Numbered(items) => items.iter().map(len).sum(),
        })
        .sum()
}

fn item(entry: Entry, lang: &Lang, sizes: &HashMap<&str, u64>) -> Item {
    let offerings = entry.offerings();
    let listing = &offerings[0].listing;
    let richest = richest(offerings, lang);
    let id = entry.id();
    let package_names: Vec<&str> = offerings
        .iter()
        .filter_map(|offering| package_name(&offering.key))
        .map(PackageName::as_str)
        .collect();
    let first_package = || package_names.first().map(|name| name.to_string());
    let (stock_icon, cached_icons, component_kind) = match &entry {
        Entry::App(app) => (
            app.stock_icon.clone(),
            app.cached_icons.clone(),
            Some(app.component_kind),
        ),
        Entry::Package(_) | Entry::Aur(_) => (None, None, None),
    };
    let package_name = match &id {
        DocId::Package(key) => package_name(key).map(PackageName::to_string),
        DocId::App(_) => None,
    };
    let name = listing
        .name
        .get(lang)
        .cloned()
        .filter(|name| !name.is_empty())
        .or(package_name)
        .or_else(first_package)
        .unwrap_or_else(|| id_text(&id));
    let kind = entry.kind();
    Item {
        kind,
        reason: entry.reason(),
        name,
        summary: listing.summary.get(lang).cloned().unwrap_or_default(),
        developer: richest.developer,
        description: richest.description,
        screenshots: richest.screenshots,
        stock_icon,
        cached_icons,
        categories: categories::of(&listing.categories),
        card: card(offerings),
        system_group: kind
            .is_system()
            .then(|| group_of(component_kind, &package_names)),
        installed: offerings.iter().any(Offering::is_installed),
        install_date: entry.install_date(),
        license: entry.license().cloned(),
        updated_at: entry.updated_at(),
        sources: sources_of(offerings),
        size_bytes: if package_names.is_empty() {
            None
        } else {
            package_names
                .iter()
                .map(|name| sizes.get(name).copied())
                .sum::<Option<u64>>()
        },
        endorsement: None,
        aur: None,
        launch: None,
        id,
        entry,
    }
}

/// The sources that offer an item, one entry each, in the order of its
/// Offerings (the default source order). A pacman package that is only
/// installed, which no repository has, is offered by no source.
fn sources_of(offerings: &[Offering]) -> Vec<ItemSource> {
    let mut sources: Vec<ItemSource> = Vec::new();
    for offering in offerings {
        let repo = match &offering.key {
            PackageKey::Pacman { repo: None, .. } => continue,
            PackageKey::Pacman {
                repo: Some(repo), ..
            } => Some(repo),
            _ => None,
        };
        let source = offering.source();
        let at = match sources.iter().position(|known| known.source == source) {
            Some(at) => at,
            None => {
                sources.push(ItemSource {
                    source,
                    repos: Vec::new(),
                });
                sources.len() - 1
            }
        };
        if let Some(repo) = repo {
            if !sources[at].repos.contains(repo) {
                sources[at].repos.push(repo.clone());
            }
        }
    }
    sources
}

fn id_text(id: &DocId) -> String {
    match id {
        DocId::App(id) => id.to_string(),
        DocId::Package(key) => package_name(key)
            .map(PackageName::to_string)
            .unwrap_or_default(),
    }
}

/// A pacman package's name, offered or only installed.
fn package_name(key: &PackageKey) -> Option<&PackageName> {
    match key {
        PackageKey::Pacman { name, .. } => Some(name),
        _ => None,
    }
}

/// The search document of `item`; the names of its community version
/// (`linked`) find it too.
fn search_doc(item: &Item, linked: Option<&AurEntry>) -> SearchDoc {
    let mut doc = own_search_doc(item);
    let aur = item
        .entry
        .offerings()
        .iter()
        .chain(linked.map_or(&[][..], AurEntry::offerings));
    for offering in aur {
        if let PackageKey::Aur { name } = &offering.key {
            if !doc.packages.contains(name) {
                doc.packages.push(name.clone());
            }
        }
    }
    doc
}

fn own_search_doc(item: &Item) -> SearchDoc {
    let entry = &item.entry;
    let offerings = entry.offerings();
    let installed = offerings.iter().any(Offering::is_installed);
    let packages: Vec<PackageName> = offerings
        .iter()
        .filter_map(|offering| package_name(&offering.key))
        .cloned()
        .collect();
    match entry {
        Entry::App(app) => {
            let Listing {
                name,
                summary,
                categories,
                keywords,
                ..
            } = offerings[0].listing.clone();
            SearchDoc {
                id: DocId::App(app.app.id().clone()),
                name,
                aliases: app.app.aliases().to_vec(),
                packages,
                keywords,
                categories,
                summary,
                jobs: Localized::new(),
                tagline: Localized::new(),
                kind: app.app.kind(),
                installed,
                editorial: item.endorsement.is_some(),
            }
        }
        Entry::Package(package) => {
            let name = packages
                .first()
                .cloned()
                .expect("a pacman package has a name");
            SearchDoc::package(
                package.offering().key.clone(),
                name,
                package.offering().listing.summary.clone(),
                package.kind,
                installed,
            )
        }
        Entry::Aur(aur) => aur.search_doc(),
    }
}

/// What the builder listens to besides the index.
#[derive(Debug)]
struct Control {
    lang: Lang,
    /// Bumped by each language change.
    asked: u64,
    /// Bumped by each wake of the cache's tree watch.
    trees: u64,
    /// Bumped by each wake of the editorial file's watch.
    editorial: u64,
    /// The AUR is shown (`sources.aur.browse` or `sources.aur.enabled`):
    /// its apps are read and shown.
    browse: bool,
    /// `sources.aur.enabled`: the AUR's apps shown are joined to the
    /// catalog's.
    link: bool,
    /// Bumped by each change of `browse` or `link`, and each wake of the
    /// archive's watch.
    archives: u64,
    /// The person's Flatpak AppStream data, while it is read
    /// ([`SnapshotHandle::set_flatpak`]).
    #[cfg(feature = "net")]
    flatpak: Option<Arc<FlatpakAppStream>>,
    /// Bumped by each change of that source and each wake of its watches:
    /// it is read again.
    #[cfg(feature = "net")]
    flatpak_trees: u64,
    /// The person's Flatpak apps and the system's, as last said
    /// ([`SnapshotHandle::set_flatpak_apps`]).
    #[cfg(feature = "net")]
    flatpak_apps: (Vec<UserApp>, Vec<SystemApp>),
    /// Bumped by each change of those: built again, nothing read again.
    #[cfg(feature = "net")]
    flatpak_installed: u64,
    stopped: bool,
}

impl Control {
    /// What a pass of the builder looks at of Flatpak: the counters.
    #[cfg(feature = "net")]
    fn flatpak_stamp(&self) -> (u64, u64) {
        (self.flatpak_trees, self.flatpak_installed)
    }

    #[cfg(not(feature = "net"))]
    fn flatpak_stamp(&self) -> (u64, u64) {
        (0, 0)
    }
}

#[derive(Debug)]
struct Shared {
    control: Mutex<Control>,
    changes: CatalogChanges,
}

impl Shared {
    fn control(&self) -> std::sync::MutexGuard<'_, Control> {
        self.control.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The running builder. Dropping it stops the thread (it ends by itself,
/// after a build in progress).
#[derive(Debug)]
pub struct SnapshotHandle {
    shared: Arc<Shared>,
    /// The cache's tree followed, when there is one and it could be
    /// watched; ends with the handle.
    _tree: Option<NameWatch>,
    /// The editorial file followed, when it could be watched.
    _editorial: Option<NameWatch>,
    /// The AUR's archive followed, when there is a cache to watch.
    _archive: Option<NameWatch>,
    /// The Flatpak remotes' AppStream data followed, while it is read.
    #[cfg(feature = "net")]
    flatpak_watches: Mutex<Vec<NameWatch>>,
}

impl SnapshotHandle {
    /// Builds again in `lang`, if it is another language.
    pub fn set_language(&self, lang: Lang) {
        {
            let mut control = self.shared.control();
            if control.lang == lang {
                return;
            }
            control.lang = lang;
            control.asked += 1;
        }
        self.shared.changes.wake();
    }

    /// Shows the AUR's apps (the AUR is shown: `browse`, or `enabled`), or
    /// drops them.
    pub fn set_browse(&self, browse: bool) {
        {
            let mut control = self.shared.control();
            if control.browse == browse {
                return;
            }
            control.browse = browse;
            control.archives += 1;
        }
        self.shared.changes.wake();
    }

    /// Joins the AUR's apps to the catalog's (`sources.aur.enabled`), or
    /// keeps them apart.
    pub fn set_link(&self, link: bool) {
        {
            let mut control = self.shared.control();
            if control.link == link {
                return;
            }
            control.link = link;
            control.archives += 1;
        }
        self.shared.changes.wake();
    }

    /// Reads the person's Flatpak AppStream data with the catalog's, or
    /// stops reading it (`None`), and builds again.
    ///
    /// Each remote's `active` link is followed by inotify, never by a
    /// timer: Flatpak swaps it in with one rename when it has a new
    /// AppStream commit, and the builder reads it again.
    #[cfg(feature = "net")]
    pub fn set_flatpak(&self, source: Option<Arc<FlatpakAppStream>>) {
        {
            let control = self.shared.control();
            let same = match (&control.flatpak, &source) {
                (None, None) => true,
                (Some(old), Some(new)) => Arc::ptr_eq(old, new),
                _ => false,
            };
            if same {
                return;
            }
        }
        // Armed before the source is stored: a change during its first
        // read wakes the builder again.
        let watches: Vec<NameWatch> = source
            .as_ref()
            .map(|source| source.watch_dirs())
            .unwrap_or_default()
            .into_iter()
            .filter_map(|dir| {
                follow(
                    &self.shared,
                    dir.join("active"),
                    "Flathub's AppStream data",
                    "it is read again at the next index publication",
                    |control| control.flatpak_trees += 1,
                )
            })
            .collect();
        {
            let mut control = self.shared.control();
            control.flatpak = source;
            control.flatpak_trees += 1;
        }
        *self
            .flatpak_watches
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = watches;
        self.shared.changes.wake();
    }

    /// Says which Flatpak apps are installed, the person's and the
    /// system's, and builds again when they changed: an offer is installed
    /// when its app is in them.
    #[cfg(feature = "net")]
    pub fn set_flatpak_apps(&self, user: Vec<UserApp>, system: Vec<SystemApp>) {
        {
            let mut control = self.shared.control();
            if control.flatpak_apps.0 == user && control.flatpak_apps.1 == system {
                return;
            }
            control.flatpak_apps = (user, system);
            control.flatpak_installed += 1;
        }
        self.shared.changes.wake();
    }

    /// How many language changes were asked for (a test's view of what
    /// [`set_language`](Self::set_language) kept).
    #[cfg(test)]
    fn language_requests(&self) -> u64 {
        self.shared.control().asked
    }
}

impl Drop for SnapshotHandle {
    fn drop(&mut self) {
        self.shared.control().stopped = true;
        self.shared.changes.wake();
    }
}

/// Starts the builder over `backend`'s packages, the AppStream data of
/// `appstream`, the file of `editorial` and, once
/// [`set_browse`](SnapshotHandle::set_browse) turns it on, the archive of
/// `aur`, in `lang`. Each snapshot goes to `send`; once it answers `false`,
/// nobody listens and the thread ends.
pub fn spawn(
    backend: Arc<PacmanBackend>,
    appstream: Arc<AppStreamSource>,
    editorial: Arc<EditorialSource>,
    aur: Arc<AurSource>,
    lang: Lang,
    send: impl FnMut(Arc<Snapshot>) -> bool + Send + 'static,
) -> io::Result<SnapshotHandle> {
    let shared = Arc::new(Shared {
        control: Mutex::new(Control {
            lang,
            asked: 0,
            trees: 0,
            editorial: 0,
            browse: false,
            link: false,
            archives: 0,
            #[cfg(feature = "net")]
            flatpak: None,
            #[cfg(feature = "net")]
            flatpak_trees: 0,
            #[cfg(feature = "net")]
            flatpak_apps: (Vec::new(), Vec::new()),
            #[cfg(feature = "net")]
            flatpak_installed: 0,
            stopped: false,
        }),
        changes: backend.catalog_changes(),
    });
    // Armed before the builder starts: a swap during its first read wakes
    // it again.
    let tree = appstream.tree_path().and_then(|current| {
        follow(
            &shared,
            current,
            "the AppStream cache",
            "a new tree is read at the next index publication",
            |control| control.trees += 1,
        )
    });
    let editorial_watch = follow(
        &shared,
        editorial.file_path(),
        "the editorial file",
        "it is read again at the next index publication",
        |control| control.editorial += 1,
    );
    let archive_watch = aur.archive_path().and_then(|archive| {
        follow(
            &shared,
            archive,
            "the AUR archive",
            "a new one is read at the next index publication",
            |control| control.archives += 1,
        )
    });
    let thread_shared = Arc::clone(&shared);
    thread::Builder::new()
        .name("hyprnux-store-catalog".to_string())
        .spawn(move || {
            let sources = Sources {
                backend: &backend,
                appstream: &appstream,
                editorial: &editorial,
                aur: &aur,
            };
            run(&sources, &thread_shared, send)
        })?;
    Ok(SnapshotHandle {
        shared,
        _tree: tree,
        _editorial: editorial_watch,
        _archive: archive_watch,
        #[cfg(feature = "net")]
        flatpak_watches: Mutex::new(Vec::new()),
    })
}

/// Follows `path` by inotify: each change it sees is noted by `count` in
/// the builder's control, and wakes the builder. A watch that cannot be
/// armed is said once, `label` naming what is not followed and `fallback`
/// what happens instead, and the builder runs without it.
fn follow(
    shared: &Arc<Shared>,
    path: PathBuf,
    label: &'static str,
    fallback: &str,
    count: fn(&mut Control),
) -> Option<NameWatch> {
    let watched = Arc::clone(shared);
    let changed = move || {
        count(&mut watched.control());
        watched.changes.wake();
    };
    NameWatch::spawn(path, label, changed)
        .map_err(|why| eprintln!("hyprnux-store: {label} is not followed ({why}); {fallback}"))
        .ok()
}

/// What the builder reads.
struct Sources<'a> {
    backend: &'a PacmanBackend,
    appstream: &'a AppStreamSource,
    editorial: &'a EditorialSource,
    aur: &'a AurSource,
}

/// The AUR's apps last read, with what they were read from.
#[derive(Default)]
struct Shown {
    /// The archive file read, and the language its index is in.
    read: Option<(Stamp, Lang)>,
    community: Option<Arc<Community>>,
    /// An archive is kept that the reader would not open
    /// ([`Change::Unreadable`]): nothing was read.
    unreadable: bool,
}

impl Shown {
    /// Whether an archive is kept and refused: read and refused whole, or
    /// not opened at all.
    fn refused(&self) -> bool {
        self.unreadable || (self.read.is_some() && self.community.is_none())
    }

    /// Follows `browse` and the archive of `aur` in `lang`: whether the
    /// apps shown changed.
    fn follow(&mut self, browse: bool, aur: &AurSource, lang: &Lang) -> bool {
        if !browse {
            let had = self.community.is_some();
            *self = Self::default();
            return had;
        }
        let known = self
            .read
            .as_ref()
            .filter(|(_, read_in)| read_in == lang)
            .map(|(stamp, _)| *stamp);
        match aur.read(known) {
            Change::Same => false,
            // Before any download there is none: nothing to say. One kept
            // that cannot be opened is said once, as refused, so a window
            // waiting for it is not left loading.
            Change::Gone => {
                let had = self.community.is_some() || self.refused();
                *self = Self::default();
                had
            }
            Change::Unreadable => {
                if self.unreadable {
                    return false;
                }
                eprintln!(
                    "hyprnux-store: the AUR archive kept cannot be opened; no AUR app is shown"
                );
                *self = Self {
                    unreadable: true,
                    ..Self::default()
                };
                true
            }
            Change::Read(stamp, archive) => {
                self.unreadable = false;
                self.read = Some((stamp, lang.clone()));
                self.community = match archive {
                    Ok(archive) => Some(Arc::new(Community::build(archive, lang))),
                    Err(why) => {
                        eprintln!(
                            "hyprnux-store: the AUR archive kept is refused ({}); no AUR app is shown",
                            why.word()
                        );
                        None
                    }
                };
                true
            }
        }
    }
}

/// The Flatpak side of a build: the AppStream data of the person's remotes
/// last read, with the bytes that read took of the budget, and the apps
/// installed as last said. Nothing without `net`.
///
/// **One budget, `limit` bytes, for the read and the build.** The remotes are
/// read with what the catalog's own index will need held back (`reserved`,
/// from [`index_reserve`]), so the read cannot take it; a build then starts
/// from a budget of `limit` that already has the read's bytes taken
/// ([`FlatpakRead::input`]), and the index share of the catalog's documents,
/// the Flatpak offers and their own index share come out of the same one.
#[cfg(feature = "net")]
struct FlatpakRead {
    /// The most the catalog retains: [`MAX_RETAINED_BYTES`], or a smaller
    /// bound a test gives.
    limit: usize,
    /// The counters and the language of the last pass.
    seen: Option<((u64, u64), Lang)>,
    /// The collections read, and the budget they were read with: its limit
    /// is `limit` less what was held back.
    read: Option<(FlatpakCatalog, RetainedBudget)>,
    /// What the last read held back for the catalog's own documents.
    reserved: usize,
    user: Vec<UserApp>,
    system: Vec<SystemApp>,
}

#[cfg(feature = "net")]
impl Default for FlatpakRead {
    fn default() -> Self {
        Self::with_limit(MAX_RETAINED_BYTES)
    }
}

#[cfg(feature = "net")]
impl FlatpakRead {
    fn with_limit(limit: usize) -> Self {
        Self {
            limit,
            seen: None,
            read: None,
            reserved: 0,
            user: Vec::new(),
            system: Vec::new(),
        }
    }

    /// Whether the collections were read with less held back than the
    /// catalog's own documents need now: their read took what those take.
    fn outgrown(&self, reserve: usize) -> bool {
        self.read.is_some() && reserve > self.reserved
    }

    /// Follows the control's Flatpak state at `stamp` in `lang`: reads the
    /// AppStream data again when its source or its trees changed, or the
    /// language did, or the share to hold back for `reserve` grew; keeps the
    /// apps said installed. Whether anything changed.
    fn follow(&mut self, shared: &Shared, stamp: (u64, u64), lang: &Lang, reserve: usize) -> bool {
        if self
            .seen
            .as_ref()
            .is_some_and(|(seen, seen_lang)| *seen == stamp && seen_lang == lang)
            && !self.outgrown(reserve)
        {
            return false;
        }
        let (source, user, system) = {
            let control = shared.control();
            (
                control.flatpak.clone(),
                control.flatpak_apps.0.clone(),
                control.flatpak_apps.1.clone(),
            )
        };
        self.apply(source, user, system, stamp, lang, reserve)
    }

    /// [`follow`](Self::follow) once the control was read: `source` is the
    /// AppStream data to read (none: Flatpak is off), `user` and `system` the
    /// apps installed, `reserve` what the catalog's own documents will take of
    /// the budget, held back from the read.
    fn apply(
        &mut self,
        source: Option<Arc<FlatpakAppStream>>,
        user: Vec<UserApp>,
        system: Vec<SystemApp>,
        stamp: (u64, u64),
        lang: &Lang,
        reserve: usize,
    ) -> bool {
        let reread = self
            .seen
            .as_ref()
            .is_none_or(|(seen, seen_lang)| seen.0 != stamp.0 || seen_lang != lang)
            || self.outgrown(reserve);
        self.seen = Some((stamp, lang.clone()));
        if reread {
            let room = self.limit.saturating_sub(reserve);
            self.reserved = reserve;
            self.read = source.map(|source| {
                let mut budget = RetainedBudget::new(room);
                let catalog = source.read(&mut budget, lang);
                (catalog, budget)
            });
        }
        self.user = user;
        self.system = system;
        true
    }

    /// What a build is given: the catalog read, and the one budget of the
    /// catalog with what that read took already taken from it.
    fn input(&self) -> (Option<FlatpakInput<'_>>, RetainedBudget) {
        let mut budget = RetainedBudget::new(self.limit);
        match &self.read {
            Some((catalog, read)) => {
                // The read's own limit was `limit` less a reserve, so what it
                // used always fits.
                let taken = budget.take(read.used());
                debug_assert!(taken, "the read used more than the catalog may hold");
                (
                    Some(FlatpakInput {
                        catalog,
                        installed: &self.user,
                        system: &self.system,
                    }),
                    budget,
                )
            }
            None => (None, budget),
        }
    }
}

/// Without `net`, no Flatpak side.
#[cfg(not(feature = "net"))]
struct FlatpakRead;

#[cfg(not(feature = "net"))]
impl FlatpakRead {
    fn follow(
        &mut self,
        _shared: &Shared,
        _stamp: (u64, u64),
        _lang: &Lang,
        _reserve: usize,
    ) -> bool {
        false
    }
}

/// One snapshot of the builder: [`Snapshot::build_with`] plus, with `net`,
/// the Flatpak apps read.
#[allow(clippy::too_many_arguments)]
fn build_snapshot(
    rows: &[PackageRow],
    catalog: &SwCatalog,
    picks: &Editorial,
    lang: &Lang,
    generation: u64,
    index_error: Option<&'static str>,
    aur: Option<&Arc<Community>>,
    flatpak: &FlatpakRead,
) -> Snapshot {
    #[cfg(feature = "net")]
    {
        let (input, mut budget) = flatpak.input();
        Snapshot::build_full(
            rows,
            catalog,
            picks,
            lang,
            generation,
            index_error,
            aur,
            input.as_ref(),
            &mut budget,
        )
    }
    #[cfg(not(feature = "net"))]
    {
        let _ = flatpak;
        Snapshot::build_with(rows, catalog, picks, lang, generation, index_error, aur)
    }
}

/// The catalog last read, with what it was read on.
struct Catalog {
    basis: Basis,
    lang: Lang,
    catalog: SwCatalog,
}

fn run(sources: &Sources<'_>, shared: &Shared, mut send: impl FnMut(Arc<Snapshot>) -> bool) {
    let Sources {
        backend,
        appstream,
        editorial,
        aur,
    } = *sources;
    let (mut lang, mut asked) = {
        let control = shared.control();
        (control.lang.clone(), control.asked)
    };
    let mut last: Option<Catalog> = None;
    // The system package's version; with no rows, the one seen last.
    let mut installed: Option<String> = None;
    // The generation of the last snapshot sent.
    let mut built: Option<u64> = None;
    // The editorial file last read, and what its last build left unmatched.
    let mut file: Option<editorial::Read> = None;
    let mut unmatched: Vec<editorial::Unmatched> = Vec::new();
    let mut shown = Shown::default();
    // Whether the last snapshot sent was given the AUR to link.
    let mut linked = false;
    // The Flatpak apps last read, with the counters they were read at.
    #[cfg(feature = "net")]
    let mut flatpak = FlatpakRead::default();
    #[cfg(not(feature = "net"))]
    let mut flatpak = FlatpakRead;
    loop {
        // Taken before the rows and the tree, so a publication or a swap
        // during the build is seen by the next wait (at worst one build
        // too many).
        let before = shared.changes.generation();
        let (trees, edits, archives, browse, link, flatpak_stamp) = {
            let control = shared.control();
            (
                control.trees,
                control.editorial,
                control.archives,
                control.browse,
                control.link,
                control.flatpak_stamp(),
            )
        };
        let input = backend.catalog_input();
        if let Ok(input) = &input {
            installed = source::installed_version(&input.rows).map(str::to_owned);
        }
        let pick = appstream.pick(installed.as_deref());
        let fresh = last
            .as_ref()
            .is_none_or(|last| last.basis != *pick.basis() || last.lang != lang);
        if fresh {
            let basis = pick.basis().clone();
            let mut catalog = appstream.read(pick).catalog;
            catalog.retain_language(&lang);
            last = Some(Catalog {
                basis,
                lang: lang.clone(),
                catalog,
            });
        }
        let read = editorial.read_after(file.as_ref());
        if let Some(line) = read.log_line(file.as_ref()) {
            eprintln!("{line}");
        }
        let edited = file.as_ref().is_none_or(|file| !file.same(&read));
        file = Some(read);
        let community_changed = shown.follow(browse, aur, &lang);
        let link_changed = linked != link;
        linked = link;
        // What pacman's own documents will take of the index, held back from
        // the read of the Flatpak remotes: at most one document per package
        // row and per component.
        let documents = last.as_ref().map_or(0, |last| {
            last.catalog
                .collections
                .iter()
                .map(|(_, collection)| collection.components.len())
                .sum::<usize>()
        });
        let documents =
            documents.saturating_add(input.as_ref().map_or(0, |input| input.rows.len()));
        let flatpak_changed =
            flatpak.follow(shared, flatpak_stamp, &lang, index_reserve(documents));
        let seen = input.as_ref().map_or(before, |input| input.generation);
        // The same index, language, tree and editorial file: the snapshot
        // sent stands.
        if fresh
            || edited
            || community_changed
            || link_changed
            || flatpak_changed
            || built != Some(seen)
        {
            let catalog = &last.as_ref().expect("read above, or kept").catalog;
            let picks = &file.as_ref().expect("read above").editorial;
            let joined = shown.community.as_ref().filter(|_| link);
            let snapshot = match input {
                Ok(input) => build_snapshot(
                    &input.rows,
                    catalog,
                    picks,
                    &lang,
                    seen,
                    None,
                    joined,
                    &flatpak,
                )
                .with_verified_repos(input.verified_repos)
                .with_lists_missing(input.lists_missing),
                Err(why) => {
                    let error = Some(why.kind());
                    build_snapshot(&[], catalog, picks, &lang, seen, error, joined, &flatpak)
                        .with_lists_missing(false)
                }
            };
            let snapshot = match joined {
                Some(_) => snapshot,
                None => snapshot.with_community(shown.community.clone()),
            }
            .with_aur_refused(shown.refused())
            .with_launchers(&SystemLaunchers::new(backend.root()));
            // Without pacman's packages every entry misses: nothing to say.
            if snapshot.index_error.is_none() {
                for line in editorial::unmatched_lines(&unmatched, &snapshot.editorial.unmatched) {
                    eprintln!("{line}");
                }
                unmatched = snapshot.editorial.unmatched.clone();
            }
            if shared.control().stopped || !send(Arc::new(snapshot)) {
                return;
            }
            built = Some(seen);
        }
        shared.changes.wait_or(seen, || {
            let control = shared.control();
            control.stopped
                || control.asked != asked
                || control.trees != trees
                || control.editorial != edits
                || control.archives != archives
                || control.flatpak_stamp() != flatpak_stamp
        });
        let control = shared.control();
        if control.stopped {
            return;
        }
        if control.asked != asked {
            asked = control.asked;
            lang = control.lang.clone();
        }
    }
}

#[cfg(test)]
mod tests;
