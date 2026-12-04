//! What Discover's showcase holds, chosen from the editorial marks of a
//! snapshot ([`Marks`](crate::catalog::editorial::Marks)): pure, no drawing.
//!
//! Discover is the shop window: it shows apps the person does not have yet,
//! so an installed app is never in it. A shelf shows only with at least
//! [`MIN_SHELF`] apps left, a collection too; the featured apps need one.
//! An app featured on top is not repeated on the picks' shelf right under
//! it. Nothing is made up: with no editorial data (or none left) the
//! showcase is empty, and Discover is its categories alone.

use crate::catalog::snapshot::Snapshot;

/// The fewest apps a shelf or a collection shows with.
pub const MIN_SHELF: usize = 3;
/// The most apps of one shelf or collection.
pub const SHELF_MAX: usize = 12;
/// The most featured apps on top.
pub const FEATURED_MAX: usize = 5;
/// The most collections shown.
pub const COLLECTIONS_MAX: usize = 3;

/// One collection as shown: its title in the snapshot's language and its
/// apps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shelf {
    pub title: String,
    pub items: Vec<usize>,
}

/// The showcase: indexes into the snapshot's items.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Showcase {
    pub featured: Vec<usize>,
    pub picks: Vec<usize>,
    pub popular: Vec<usize>,
    pub new: Vec<usize>,
    pub collections: Vec<Shelf>,
}

impl Showcase {
    /// The showcase of `snapshot`, see the module docs.
    pub fn of(snapshot: &Snapshot) -> Self {
        let marks = &snapshot.editorial;
        let wanted = |at: &&usize| snapshot.items.get(**at).is_some_and(|item| !item.installed);
        let shelf = |list: &mut dyn Iterator<Item = &usize>, skip: &[usize]| -> Vec<usize> {
            let items: Vec<usize> = list
                .filter(wanted)
                .filter(|at| !skip.contains(at))
                .copied()
                .take(SHELF_MAX)
                .collect();
            if items.len() >= MIN_SHELF {
                items
            } else {
                Vec::new()
            }
        };
        let featured: Vec<usize> = marks
            .featured
            .iter()
            .filter(wanted)
            .copied()
            .take(FEATURED_MAX)
            .collect();
        let picks = shelf(&mut marks.picks.iter(), &featured);
        let popular = shelf(&mut marks.popular.iter(), &[]);
        let new = shelf(&mut marks.new.iter().map(|(at, _)| at), &[]);
        let collections = marks
            .collections
            .iter()
            .filter_map(|collection| {
                let items = shelf(&mut collection.items.iter(), &[]);
                let title = collection.title.get(&snapshot.lang)?.clone();
                (!items.is_empty()).then_some(Shelf { title, items })
            })
            .take(COLLECTIONS_MAX)
            .collect();
        Self {
            featured,
            picks,
            popular,
            new,
            collections,
        }
    }

    /// Nothing to show: Discover is its categories alone.
    pub fn is_empty(&self) -> bool {
        self.featured.is_empty()
            && self.picks.is_empty()
            && self.popular.is_empty()
            && self.new.is_empty()
            && self.collections.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::editorial::CollectionMarks;
    use crate::catalog::Localized;

    /// Twenty apps `Graphics 000`… of which the first `installed` are
    /// installed.
    fn snapshot(installed: usize) -> Snapshot {
        crate::ui::test_category_snapshot(&[("Graphics", 20)], installed)
    }

    fn at(snapshot: &Snapshot, n: usize) -> usize {
        let name = format!("Graphics {n:03}");
        snapshot
            .items
            .iter()
            .position(|item| item.name == name)
            .unwrap()
    }

    fn title(en: &str, fr: &str) -> Localized {
        let mut title = Localized::new();
        title.set(Some("en".parse().unwrap()), en.to_string());
        title.set(Some("fr".parse().unwrap()), fr.to_string());
        title
    }

    #[test]
    fn no_editorial_data_is_an_empty_showcase() {
        let snapshot = snapshot(0);
        let showcase = Showcase::of(&snapshot);
        assert!(showcase.is_empty());
        assert_eq!(showcase, Showcase::default());
    }

    /// The shelves keep the file's order, drop the installed apps, need
    /// three apps, and the picks leave out the featured ones.
    #[test]
    fn the_shelves_hold_only_apps_not_installed_and_at_least_three() {
        let mut snapshot = snapshot(2);
        let n: Vec<usize> = (0..20).map(|n| at(&snapshot, n)).collect();
        snapshot.editorial.featured = vec![n[0], n[5]];
        snapshot.editorial.picks = vec![n[5], n[6], n[7], n[8]];
        snapshot.editorial.popular = vec![n[1], n[9], n[10]];
        snapshot.editorial.new = vec![(n[11], 3), (n[12], 2), (n[13], 1)];
        snapshot.editorial.collections = vec![
            CollectionMarks {
                id: "draw".to_string(),
                title: title("To draw", "Pour dessiner"),
                items: vec![n[14], n[15], n[16]],
            },
            CollectionMarks {
                id: "short".to_string(),
                title: title("Short", "Courte"),
                items: vec![n[0], n[17], n[18]],
            },
        ];
        let showcase = Showcase::of(&snapshot);
        // Graphics 000 and 001 are installed.
        assert_eq!(showcase.featured, [n[5]]);
        assert_eq!(showcase.picks, [n[6], n[7], n[8]]);
        // Two left after the installed one: no shelf.
        assert!(showcase.popular.is_empty());
        assert_eq!(showcase.new, [n[11], n[12], n[13]]);
        assert_eq!(showcase.collections.len(), 1);
        assert_eq!(showcase.collections[0].title, "To draw");
        assert_eq!(showcase.collections[0].items, [n[14], n[15], n[16]]);
        assert!(!showcase.is_empty());
    }

    #[test]
    fn a_shelf_is_cut_at_its_bound() {
        let mut snapshot = snapshot(0);
        let all: Vec<usize> = (0..20).map(|n| at(&snapshot, n)).collect();
        snapshot.editorial.popular = all.clone();
        snapshot.editorial.featured = all;
        let showcase = Showcase::of(&snapshot);
        assert_eq!(showcase.popular.len(), SHELF_MAX);
        assert_eq!(showcase.featured.len(), FEATURED_MAX);
    }
}
