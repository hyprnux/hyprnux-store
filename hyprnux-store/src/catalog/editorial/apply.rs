//! The matcher: each entry on the one item its id resolves to, checked on
//! that item's own Offerings (see the module docs of [`super`]).

use std::collections::{HashMap, HashSet};

use serde::Serialize;

use super::{Editorial, EntryKind};
use crate::backend::pacman::index::PackageRow;
use crate::catalog::merge::Entry as MergeEntry;
use crate::catalog::search::DocId;
use crate::catalog::snapshot::{Endorsement, Item, ItemId};
use crate::catalog::Localized;
use crate::catalog::PackageKey;
use crate::ident::{AppId, PackageName, RepoName};

/// The most "marks nothing" lines one build logs; the rest is one count.
const LINES_MAX: usize = 32;

/// How many entries of each kind marked their app.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Matched {
    pub pick: usize,
    pub starter: usize,
    pub new: usize,
    pub featured: usize,
    pub popular: usize,
    /// The apps listed in collections that show, every collection counted.
    pub collected: usize,
}

/// Why an entry marks nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Miss {
    /// No item has the id, nor holds it as an alias.
    NoApp,
    /// The id names a package with no component: never marked in v1.
    NotAnApp,
    /// The app has one of the entry's `(repo, package)`, but pacman might
    /// install that name from a repository before it (unread, partial, or
    /// an unknown order).
    DoubtfulRepo,
    /// The app has none of the entry's `(repo, package)`.
    NoSource,
}

impl Miss {
    /// A fixed word, for the logs and `--check-catalog`.
    pub fn word(self) -> &'static str {
        match self {
            Self::NoApp => "no-app",
            Self::NotAnApp => "not-an-app",
            Self::DoubtfulRepo => "doubtful-repo",
            Self::NoSource => "no-source",
        }
    }
}

/// An entry that marks nothing.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Unmatched {
    pub id: AppId,
    pub kind: EntryKind,
    pub why: Miss,
}

/// One collection as Discover shows it: its id, its title, and the items
/// its apps' entries marked, in the collection's order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CollectionMarks {
    pub id: String,
    pub title: Localized,
    /// Each item once; an app whose entries all marked nothing is left out.
    pub items: Vec<usize>,
}

/// What the editorial data marked in one snapshot, beyond the picks (on
/// their items): the shelves, as indexes into the snapshot's items.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Marks {
    /// In the file's order, each item once. No screen shows them yet.
    pub starters: Vec<usize>,
    /// The picks, in the file's order, each item once (their mark is on
    /// the item too).
    pub picks: Vec<usize>,
    /// In the file's order, each item once.
    pub featured: Vec<usize>,
    /// In the file's order (the most popular first), each item once.
    pub popular: Vec<usize>,
    /// In the file's order; a collection none of whose apps marked anything
    /// is left out.
    pub collections: Vec<CollectionMarks>,
    /// The tagline of each item an entry with one marked: the first such
    /// entry's. Plain text, drawn as text, never indexed.
    pub taglines: HashMap<usize, Localized>,
    /// With the day each was added (days since 1970-01-01), newest first,
    /// the file's order within a day; each item once.
    pub new: Vec<(usize, i64)>,
    pub matched: Matched,
    /// In the file's order.
    pub unmatched: Vec<Unmatched>,
    /// The Offering whose `(repo, package)` made each mark, per item and
    /// kind: the first entry of that kind to match the item.
    offerings: HashMap<(ItemId, EntryKind), PackageKey>,
}

impl Marks {
    /// The key of the Offering that made `id`'s mark of `kind`; `None` when
    /// the item has no such mark. A mark covers that package, not the whole
    /// card: whatever shows it (a badge, a shelf) must target this key with
    /// the card's main install action and the app page, or show the mark
    /// only when the chosen offer is this key. Never a mark on a package
    /// the recommendation does not cover.
    pub fn matched_offering(&self, id: &ItemId, kind: EntryKind) -> Option<&PackageKey> {
        self.offerings.get(&(id.clone(), kind))
    }
}

/// Marks `items` from `editorial`. `by_id` is the snapshot's
/// ([`Snapshot::by_id`](crate::catalog::snapshot::Snapshot::by_id)), so an
/// entry's id resolves as [`Snapshot::item`] does, alias included; `rows`
/// say which repository is certain for each name. An entry marks its item
/// when one of the item's Offerings is a `(repo, package)` the entry names
/// and pacman certainly installs that name from that repository; otherwise
/// it marks nothing, and no other item, package or alias is tried.
///
/// [`Snapshot::item`]: crate::catalog::snapshot::Snapshot::item
pub fn apply(
    editorial: &Editorial,
    items: &mut [Item],
    by_id: &HashMap<ItemId, usize>,
    rows: &[PackageRow],
) -> Marks {
    let certain: HashSet<(&RepoName, &PackageName)> = rows
        .iter()
        .filter_map(|row| {
            let offered = row.offered.as_ref().filter(|offered| offered.pinned)?;
            Some((&offered.repo, &row.name))
        })
        .collect();
    let mut marks = Marks::default();
    // Where each entry id that marked something landed: the only way a
    // collection reaches an item.
    let mut landed: HashMap<&AppId, usize> = HashMap::new();
    for entry in editorial.entries() {
        let found = by_id
            .get(&DocId::App(entry.id.clone()))
            .copied()
            .ok_or(Miss::NoApp)
            .and_then(|at| {
                let MergeEntry::App(app) = &items[at].entry else {
                    return Err(Miss::NotAnApp);
                };
                let mut why = Miss::NoSource;
                for offering in app.app.offerings() {
                    let PackageKey::Pacman {
                        repo: Some(repo),
                        name,
                    } = &offering.key
                    else {
                        continue;
                    };
                    let named = entry
                        .sources
                        .iter()
                        .any(|source| source.repo == *repo && source.package == *name);
                    if !named {
                        continue;
                    }
                    if certain.contains(&(repo, name)) {
                        return Ok((at, offering.key.clone()));
                    }
                    why = Miss::DoubtfulRepo;
                }
                Err(why)
            });
        let (at, key) = match found {
            Ok(found) => found,
            Err(why) => {
                marks.unmatched.push(Unmatched {
                    id: entry.id.clone(),
                    kind: entry.kind,
                    why,
                });
                continue;
            }
        };
        marks
            .offerings
            .entry((items[at].id.clone(), entry.kind))
            .or_insert(key);
        landed.entry(&entry.id).or_insert(at);
        if let Some(tagline) = &entry.tagline {
            marks.taglines.entry(at).or_insert_with(|| tagline.clone());
        }
        let once = |list: &mut Vec<usize>| {
            if !list.contains(&at) {
                list.push(at);
            }
        };
        match entry.kind {
            EntryKind::Pick => {
                items[at].endorsement = Some(Endorsement::Pick);
                once(&mut marks.picks);
                marks.matched.pick += 1;
            }
            EntryKind::Featured => {
                once(&mut marks.featured);
                marks.matched.featured += 1;
            }
            EntryKind::Popular => {
                once(&mut marks.popular);
                marks.matched.popular += 1;
            }
            EntryKind::Starter => {
                once(&mut marks.starters);
                marks.matched.starter += 1;
            }
            EntryKind::New => {
                if !marks.new.iter().any(|(known, _)| *known == at) {
                    // Always there for a `new` entry (checked at the read).
                    marks.new.push((at, entry.added.unwrap_or_default()));
                }
                marks.matched.new += 1;
            }
        }
    }
    // Stable: the same day keeps the file's order.
    marks
        .new
        .sort_by_key(|(_, added)| std::cmp::Reverse(*added));
    for collection in editorial.collections() {
        let mut shown: Vec<usize> = Vec::new();
        for at in collection.apps.iter().filter_map(|app| landed.get(app)) {
            if !shown.contains(at) {
                shown.push(*at);
            }
        }
        if shown.is_empty() {
            continue;
        }
        marks.matched.collected += shown.len();
        marks.collections.push(CollectionMarks {
            id: collection.id.clone(),
            title: collection.title.clone(),
            items: shown,
        });
    }
    marks
}

/// The lines to log for `after`'s entries that mark nothing and were not
/// already in `before` (the previous build's), so a rebuild repeats none: at
/// most [`LINES_MAX`], then one count. The id through [`AppId`]'s
/// `Display`, the kind and the reason as fixed words; never a repository.
pub fn unmatched_lines(before: &[Unmatched], after: &[Unmatched]) -> Vec<String> {
    let known: HashSet<&Unmatched> = before.iter().collect();
    let fresh: Vec<&Unmatched> = after.iter().filter(|miss| !known.contains(miss)).collect();
    let mut lines: Vec<String> = fresh
        .iter()
        .take(LINES_MAX)
        .map(|miss| {
            format!(
                "hyprnux-store: editorial {} ({}) marks nothing: {}",
                miss.id,
                miss.kind.word(),
                miss.why.word()
            )
        })
        .collect();
    if fresh.len() > LINES_MAX {
        lines.push(format!(
            "hyprnux-store: editorial: {} more entries mark nothing",
            fresh.len() - LINES_MAX
        ));
    }
    lines
}
