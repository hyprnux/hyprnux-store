//! Sorting and filtering a list of items: the pure engine behind the sort
//! menu and the filters of a category page and of a search. No iced, no
//! network, no process; it only reads [`Item`]s.
//!
//! A [`ListQuery`] (a [`Sort`] and [`Filters`]) is applied to a list of
//! candidates, indexes into a snapshot's items, and gives a [`Listing`]: the
//! kept items in order, the [`Counts`] for the filters window and, for each
//! filter that is on, [`Widen`], how many results the list would have
//! without it.
//!
//! **Sorts.** [`Sort::Relevance`] keeps the order of the candidates (the
//! search's ranking), so it only means something for a search. [`Sort::Name`]
//! (A–Z) is the default of a category. [`Sort::Updated`] puts the newest
//! build first and the items with no date last. Ties are broken the same
//! way everywhere, by folded name then by id, so a sort never depends on the
//! order the candidates came in.
//!
//! **Filters** combine with AND. « Libre uniquement » ([`Filters::free_only`])
//! keeps what the license classifier calls free; an unknown or missing
//! license is left out (nothing is guessed free), and [`Counts::no_info`]
//! says how many that is. The source filter ([`Filters::sources`]) keeps what
//! one of the chosen sources offers; an item no source offers (only
//! installed) never matches it. The picks filter ([`Filters::picks_only`])
//! keeps the items the Hyprnux team recommends ([`Item::endorsement`]); it
//! says nothing more about them. There is no filter for sandboxing or
//! verified publishers: the data does not exist yet.
//!
//! **Counts** are computed over the candidates that pass every *other*
//! filter, so each one says what turning its own filter on would give. The
//! source filter's [`Counts::by_source`] lists every source the candidates
//! offer, even with a count of 0; the screens show the filter only when
//! [`Counts::offers_source_choice`] (more than one source), and the picks
//! filter only when [`Counts::picks_offered`] (the snapshot holds a pick).
//!
//! **Cost.** One pass over the candidates for the counts and the filters,
//! then one sort of what is kept; it holds a folded name per kept item for
//! the time of the sort. The budget and the figures are in `latency.rs`.

#[cfg(test)]
mod latency;
#[cfg(test)]
mod tests;

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use super::license::LicenseKind;
use super::snapshot::Item;
use crate::ident::SourceId;
use crate::search_text;

/// Where a list is shown: it decides which sorts are offered and which one
/// is the default.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Context {
    /// A category page.
    Category,
    /// The results of a search.
    Search,
}

/// How a list is ordered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Sort {
    /// The order of the candidates; the search's ranking.
    Relevance,
    /// A–Z.
    Name,
    /// Newest build first, no date last.
    Updated,
}

impl Sort {
    /// The sorts a list offers, the default first. Relevance is for
    /// searches only: a category has no ranking to keep.
    pub fn offered(context: Context) -> &'static [Sort] {
        match context {
            Context::Category => &[Self::Name, Self::Updated],
            Context::Search => &[Self::Relevance, Self::Name, Self::Updated],
        }
    }

    /// The sort a list starts with: A–Z for a category (no popularity data
    /// exists to rank by), Relevance for a search.
    pub fn default_for(context: Context) -> Self {
        match context {
            Context::Category => Self::Name,
            Context::Search => Self::Relevance,
        }
    }
}

/// What a filter is, for [`Widen`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FilterKind {
    Free,
    Source,
    Picks,
}

/// The filters that are on; none is the default and keeps everything.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Filters {
    /// « Libre uniquement »: free licenses only.
    pub free_only: bool,
    /// Offered by one of these sources; empty means the filter is off.
    pub sources: BTreeSet<SourceId>,
    /// « Choix de Hyprnux »: only what the team recommends.
    pub picks_only: bool,
}

impl Filters {
    pub fn is_active(&self, kind: FilterKind) -> bool {
        match kind {
            FilterKind::Free => self.free_only,
            FilterKind::Source => !self.sources.is_empty(),
            FilterKind::Picks => self.picks_only,
        }
    }

    /// Whether every filter is off.
    pub fn is_empty(&self) -> bool {
        self.active_count() == 0
    }

    /// These filters with `kind` off, whatever it held.
    pub fn without(&self, kind: FilterKind) -> Self {
        let mut filters = self.clone();
        match kind {
            FilterKind::Free => filters.free_only = false,
            FilterKind::Source => filters.sources.clear(),
            FilterKind::Picks => filters.picks_only = false,
        }
        filters
    }

    /// How many filters are on (the filters button's badge).
    pub fn active_count(&self) -> usize {
        usize::from(self.is_active(FilterKind::Free))
            + usize::from(self.is_active(FilterKind::Source))
            + usize::from(self.is_active(FilterKind::Picks))
    }
}

/// A sort and the filters: what a list is asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListQuery {
    pub sort: Sort,
    pub filters: Filters,
}

/// How many results the list has without one filter that is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Widen {
    pub filter: FilterKind,
    /// The candidates that pass every other filter.
    pub results: usize,
}

/// The numbers of the filters window, over the candidates that pass the
/// other filters (see the module docs).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Counts {
    /// The candidates, before any filter.
    pub candidates: usize,
    /// What every filter keeps: the length of [`Listing::items`].
    pub kept: usize,
    /// What « Libre uniquement » alone would keep.
    pub free: usize,
    /// With no license information (none read, or one not understood): the
    /// « N sans information » under « Libre uniquement », and what that
    /// filter leaves out for lack of it.
    pub no_info: usize,
    /// Per source the candidates offer (all of them, 0 included), what the
    /// source filter would keep with that source alone.
    pub by_source: BTreeMap<SourceId, usize>,
    /// What « Choix de Hyprnux » alone would keep.
    pub picks: usize,
    /// Whether the snapshot holds any pick at all, so the filter is worth
    /// showing. Not known to [`ListQuery::apply`], which sees only the
    /// items it is given: `Snapshot::list` sets it.
    pub picks_offered: bool,
}

impl Counts {
    /// Whether the candidates are offered by more than one source: the only
    /// case where a source filter has anything to choose.
    pub fn offers_source_choice(&self) -> bool {
        self.by_source.len() > 1
    }
}

/// The answer of [`ListQuery::apply`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Listing {
    /// The kept items, as indexes into the slice given, in the order asked.
    pub items: Vec<usize>,
    pub counts: Counts,
    /// One entry per filter that is on, in [`FilterKind`] order.
    pub widen: Vec<Widen>,
}

impl Widen {
    /// The widening of `widens` that gives the most results, the first of
    /// equals: what taking off one filter would show at best. The one rule
    /// for the screens' words and for the apps they suggest.
    pub fn widest(widens: &[Widen]) -> Option<Widen> {
        let mut widest: Option<Widen> = None;
        for widen in widens {
            if widest.is_none_or(|best| widen.results > best.results) {
                widest = Some(*widen);
            }
        }
        widest
    }
}

impl Listing {
    /// [`Widen::widest`] of this listing.
    pub fn widest(&self) -> Option<Widen> {
        Widen::widest(&self.widen)
    }
}

impl ListQuery {
    /// This query with `kind` off: same sort, one filter fewer.
    pub fn without(&self, kind: FilterKind) -> Self {
        Self {
            sort: self.sort,
            filters: self.filters.without(kind),
        }
    }

    /// The default of `context`: its default sort, no filter.
    pub fn new(context: Context) -> Self {
        Self {
            sort: Sort::default_for(context),
            filters: Filters::default(),
        }
    }

    /// Sorts and filters `candidates` (indexes into `items`, in the order
    /// the caller ranks them; an index past the end is skipped).
    pub(in crate::catalog) fn apply(&self, items: &[Item], candidates: &[usize]) -> Listing {
        let filters = &self.filters;
        let mut counts = Counts::default();
        // What the other two filters keep, for each of the three: the
        // results without that filter.
        let (mut without_free, mut without_source, mut without_picks) = (0, 0, 0);
        let mut kept: Vec<usize> = Vec::new();
        for &at in candidates {
            let Some(item) = items.get(at) else { continue };
            counts.candidates += 1;
            let kind = item.license.as_ref().map(|license| license.kind);
            let free = kind == Some(LicenseKind::Free);
            let picked = item.endorsement.is_some();
            let source_ok = filters.sources.is_empty()
                || item
                    .sources
                    .iter()
                    .any(|offer| filters.sources.contains(&offer.source));
            let free_ok = !filters.free_only || free;
            let picks_ok = !filters.picks_only || picked;
            for offer in &item.sources {
                let count = counts.by_source.entry(offer.source).or_insert(0);
                *count += usize::from(free_ok && picks_ok);
            }
            if source_ok && picks_ok {
                without_free += 1;
                counts.free += usize::from(free);
                counts.no_info += usize::from(matches!(kind, None | Some(LicenseKind::Unknown)));
            }
            if source_ok && free_ok {
                without_picks += 1;
                counts.picks += usize::from(picked);
            }
            if free_ok && picks_ok {
                without_source += 1;
            }
            if free_ok && source_ok && picks_ok {
                kept.push(at);
            }
        }
        counts.kept = kept.len();
        let widen = [
            (FilterKind::Free, without_free),
            (FilterKind::Source, without_source),
            (FilterKind::Picks, without_picks),
        ]
        .into_iter()
        .filter(|(filter, _)| filters.is_active(*filter))
        .map(|(filter, results)| Widen { filter, results })
        .collect();
        Listing {
            items: self.order(items, kept),
            counts,
            widen,
        }
    }

    fn order(&self, items: &[Item], kept: Vec<usize>) -> Vec<usize> {
        let newest_first = match self.sort {
            Sort::Relevance => return kept,
            Sort::Name => false,
            Sort::Updated => true,
        };
        let mut rows: Vec<(String, usize)> = kept
            .into_iter()
            .map(|at| (search_text::fold(&items[at].name), at))
            .collect();
        let by_name = |a: &(String, usize), b: &(String, usize)| {
            a.0.cmp(&b.0)
                .then_with(|| items[a.1].id.cmp(&items[b.1].id))
        };
        if newest_first {
            rows.sort_unstable_by(|a, b| {
                // Newest first; no date after every date.
                match (items[a.1].updated_at, items[b.1].updated_at) {
                    (Some(da), Some(db)) => db.cmp(&da),
                    (Some(_), None) => Ordering::Less,
                    (None, Some(_)) => Ordering::Greater,
                    (None, None) => Ordering::Equal,
                }
                .then_with(|| by_name(a, b))
            });
        } else {
            rows.sort_unstable_by(by_name);
        }
        rows.into_iter().map(|(_, at)| at).collect()
    }
}
