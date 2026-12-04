//! The store's ten categories (`docs/ux-information-architecture.md`,
//! "Categories"), from the freedesktop main and additional categories an
//! AppStream component lists. A data table, not code: an app belongs to
//! every category one of its freedesktop categories maps to.
//!
//! `AudioVideo` is the freedesktop main category both players and editors
//! carry next to `Audio` or `Video`; alone, it counts as Video.

/// One of the ten categories, in the order the grid shows them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Category {
    Internet,
    Communication,
    Office,
    /// "Photos & drawing".
    Graphics,
    /// "Music & audio".
    Audio,
    Video,
    Games,
    Learning,
    Development,
    Utilities,
}

impl Category {
    /// Every category, in grid order.
    pub const ALL: [Category; 10] = [
        Category::Internet,
        Category::Communication,
        Category::Office,
        Category::Graphics,
        Category::Audio,
        Category::Video,
        Category::Games,
        Category::Learning,
        Category::Development,
        Category::Utilities,
    ];

    /// A fixed word, for a report and a later message key.
    pub fn id(self) -> &'static str {
        match self {
            Category::Internet => "internet",
            Category::Communication => "communication",
            Category::Office => "office",
            Category::Graphics => "graphics",
            Category::Audio => "audio",
            Category::Video => "video",
            Category::Games => "games",
            Category::Learning => "learning",
            Category::Development => "development",
            Category::Utilities => "utilities",
        }
    }

    /// The category [`id`](Self::id) names, if any.
    pub fn from_id(id: &str) -> Option<Category> {
        Self::ALL.into_iter().find(|category| category.id() == id)
    }

    /// Its place in [`ALL`](Self::ALL).
    pub fn index(self) -> usize {
        self as usize
    }
}

/// Which freedesktop categories put an app in which category.
const TABLE: &[(&str, Category)] = &[
    ("Network", Category::Internet),
    ("WebBrowser", Category::Internet),
    ("Chat", Category::Communication),
    ("Email", Category::Communication),
    ("InstantMessaging", Category::Communication),
    ("VideoConference", Category::Communication),
    ("Office", Category::Office),
    ("WordProcessor", Category::Office),
    ("Spreadsheet", Category::Office),
    ("Graphics", Category::Graphics),
    ("Audio", Category::Audio),
    ("Video", Category::Video),
    ("Game", Category::Games),
    ("Education", Category::Learning),
    ("Science", Category::Learning),
    ("Development", Category::Development),
    ("Utility", Category::Utilities),
    ("Accessibility", Category::Utilities),
];

/// The categories of an app with these freedesktop categories, in grid
/// order, each once. Matching is exact, as the specification spells them.
pub fn of<S: AsRef<str>>(freedesktop: &[S]) -> Vec<Category> {
    let has = |wanted: &str| freedesktop.iter().any(|name| name.as_ref() == wanted);
    let mut found: Vec<Category> = TABLE
        .iter()
        .filter(|(name, _)| has(name))
        .map(|(_, category)| *category)
        .collect();
    if has("AudioVideo") && !has("Audio") && !has("Video") {
        found.push(Category::Video);
    }
    found.sort();
    found.dedup();
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn freedesktop_categories_map_through_the_table_with_multi_membership() {
        assert_eq!(of(&["Network", "WebBrowser"]), [Category::Internet]);
        assert_eq!(
            of(&["Graphics", "2DGraphics", "RasterGraphics", "GTK"]),
            [Category::Graphics]
        );
        assert_eq!(
            of(&["Network", "Chat", "Game"]),
            [Category::Internet, Category::Communication, Category::Games]
        );
        assert_eq!(of(&["Education", "Science", "Math"]), [Category::Learning]);
        assert_eq!(of(&["Accessibility"]), [Category::Utilities]);
        assert_eq!(of(&["Development", "IDE"]), [Category::Development]);
        assert_eq!(of(&["Spreadsheet"]), [Category::Office]);
        assert_eq!(of(&["VideoConference"]), [Category::Communication]);
        // Unknown or differently spelled names map to nothing.
        assert!(of(&["System", "Settings", "network", "Utility "]).is_empty());
        assert!(of::<&str>(&[]).is_empty());
    }

    #[test]
    fn audio_video_alone_is_video_and_beside_audio_or_video_adds_nothing() {
        assert_eq!(of(&["AudioVideo", "Player"]), [Category::Video]);
        assert_eq!(of(&["AudioVideo", "Audio", "Player"]), [Category::Audio]);
        assert_eq!(of(&["AudioVideo", "Video"]), [Category::Video]);
        assert_eq!(
            of(&["AudioVideo", "Audio", "Video"]),
            [Category::Audio, Category::Video]
        );
    }

    #[test]
    fn every_category_is_reachable_and_has_its_own_word() {
        for category in Category::ALL {
            assert_eq!(Category::ALL[category.index()], category);
            assert!(TABLE.iter().any(|(_, mapped)| *mapped == category));
        }
        let ids: std::collections::BTreeSet<_> = Category::ALL.iter().map(|c| c.id()).collect();
        assert_eq!(ids.len(), Category::ALL.len());
        assert_eq!(ids.len(), 10);
    }
}
