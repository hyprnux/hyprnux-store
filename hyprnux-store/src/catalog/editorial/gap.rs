//! Why Discover's showcase may be empty ([`ShowcaseGap`]): pure, from what
//! the editorial data marked and whether a list of pacman's order is
//! missing on this computer. Discover says it in one sentence over the
//! categories, and only while its showcase is empty.

use super::{Marks, Miss};

/// Why the editorial data gives Discover nothing to show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShowcaseGap {
    /// A repository of pacman's order has no list on this computer (the
    /// system never synced it) and entries miss because of it
    /// ([`Miss::DoubtfulRepo`]): a system update fetches every list.
    ListsMissing,
    /// Nothing of the selection reached an app, for another reason: no
    /// editorial file, a refused one, or entries that name nothing here.
    NoSelection,
}

impl ShowcaseGap {
    /// Why `marks` may leave the showcase empty. `lists_missing` says a
    /// repository of the order has no list in the copy
    /// ([`PacmanIndex::lacks_a_database`](crate::backend::pacman::index::PacmanIndex::lacks_a_database)).
    /// `None` once the selection marked apps and no list is to blame: a
    /// showcase still empty then holds only apps the person has, and there
    /// is nothing to explain.
    pub fn of(lists_missing: bool, marks: &Marks) -> Option<Self> {
        let doubtful = marks
            .unmatched
            .iter()
            .any(|entry| entry.why == Miss::DoubtfulRepo);
        if lists_missing && doubtful {
            return Some(Self::ListsMissing);
        }
        let marked = !(marks.featured.is_empty()
            && marks.picks.is_empty()
            && marks.popular.is_empty()
            && marks.new.is_empty()
            && marks.collections.is_empty());
        if marked {
            return None;
        }
        Some(Self::NoSelection)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::editorial::{EntryKind, Unmatched};

    fn missed(why: Miss) -> Unmatched {
        Unmatched {
            id: "org.gimp.GIMP".parse().unwrap(),
            kind: EntryKind::Pick,
            why,
        }
    }

    fn missing_all(why: &[Miss]) -> Marks {
        let mut marks = Marks::default();
        marks.unmatched.extend(why.iter().copied().map(missed));
        marks
    }

    /// No file, a refused one, or entries that name no app here: nothing
    /// marked, and no list to blame, whether one is missing or not.
    #[test]
    fn nothing_marked_with_no_list_to_blame_is_no_selection() {
        for lists_missing in [false, true] {
            assert_eq!(
                ShowcaseGap::of(lists_missing, &Marks::default()),
                Some(ShowcaseGap::NoSelection)
            );
            let marks = missing_all(&[Miss::NoApp, Miss::NotAnApp, Miss::NoSource]);
            assert_eq!(
                ShowcaseGap::of(lists_missing, &marks),
                Some(ShowcaseGap::NoSelection)
            );
        }
        // A doubtful entry with every list there (one unreadable, or an
        // unknown order): an update would not bring it.
        let marks = missing_all(&[Miss::DoubtfulRepo]);
        assert_eq!(
            ShowcaseGap::of(false, &marks),
            Some(ShowcaseGap::NoSelection)
        );
    }

    #[test]
    fn doubtful_entries_with_a_list_missing_are_lists_missing() {
        let marks = missing_all(&[Miss::NoApp, Miss::DoubtfulRepo]);
        assert_eq!(
            ShowcaseGap::of(true, &marks),
            Some(ShowcaseGap::ListsMissing)
        );
        // An app marked beside them: the list still holds back the others.
        let mut marks = missing_all(&[Miss::DoubtfulRepo]);
        marks.picks = vec![0];
        assert_eq!(
            ShowcaseGap::of(true, &marks),
            Some(ShowcaseGap::ListsMissing)
        );
    }

    /// Each shelf the showcase draws from, marked alone: no gap.
    #[test]
    fn a_selection_that_marked_apps_has_no_gap() {
        let shelves: [fn(&mut Marks); 5] = [
            |marks| marks.featured = vec![0],
            |marks| marks.picks = vec![0],
            |marks| marks.popular = vec![0],
            |marks| marks.new = vec![(0, 1)],
            |marks| {
                marks.collections = vec![crate::catalog::editorial::CollectionMarks {
                    id: "to-draw".to_string(),
                    title: crate::catalog::Localized::new(),
                    items: vec![0],
                }]
            },
        ];
        for (at, mark) in shelves.iter().enumerate() {
            for lists_missing in [false, true] {
                let mut marks = missing_all(&[Miss::NoApp]);
                mark(&mut marks);
                assert_eq!(ShowcaseGap::of(lists_missing, &marks), None, "shelf {at}");
            }
        }
    }
}
