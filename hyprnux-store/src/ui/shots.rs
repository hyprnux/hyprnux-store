//! The screenshots of an app's page and what the page draws in their place
//!: the pictures the window holds, by the address the catalog
//! names them by, the strip they make, and the highlights an app without
//! any shows instead.
//!
//! **Nothing is fetched here.** A picture shows only once something put it
//! in [`ShotImages`]: the window's loader (`app/shots_flow.rs`, `net`
//! feature) does, for the page shown only: `Loading` when it asks,
//! `Loaded` with the bitmap `media` decoded off the UI thread, or `Failed`.
//! Without the image consent nothing is asked, and the page says so in one
//! quiet line under « Aperçu » while `images.remote` is `ask` ([`asks`]).
//!
//! [`asks`]: ShotImages::asks
//!
//! A caption is the catalog's untrusted text: drawn as plain text.

use std::collections::HashMap;

use hyprnux_ui::components::{GalleryItem, RemoteImageState};

use crate::catalog::{Block, Lang, Shot};

/// The most screenshots a page's strip shows.
pub const STRIP_MAX: usize = 6;

/// The fewest and the most items a list of the description must have to be
/// drawn as highlights, and the longest item.
pub const HIGHLIGHTS_MIN: usize = 2;
pub const HIGHLIGHTS_MAX: usize = 6;
pub const HIGHLIGHT_CHARS_MAX: usize = 120;

/// The pictures the window holds, by their catalog address: the page
/// shown's only, and whether that page offers to show them.
#[derive(Debug, Default)]
pub struct ShotImages {
    pictures: HashMap<String, RemoteImageState>,
    asks: bool,
}

impl ShotImages {
    pub fn get(&self, url: &str) -> Option<&RemoteImageState> {
        self.pictures.get(url)
    }

    /// Where the picture at `url` is: what the loader says.
    #[cfg_attr(not(feature = "net"), allow(dead_code))]
    pub fn set(&mut self, url: String, state: RemoteImageState) {
        self.pictures.insert(url, state);
    }

    /// Another page: none of the pictures held is its.
    #[cfg_attr(not(feature = "net"), allow(dead_code))]
    pub fn clear(&mut self) {
        self.pictures.clear();
    }

    /// The pictures shown or on their way: what the strip may draw.
    #[cfg_attr(not(feature = "net"), allow(dead_code))]
    pub fn shown(&self) -> usize {
        self.pictures
            .values()
            .filter(|state| !matches!(state, RemoteImageState::Failed))
            .count()
    }

    /// Whether the page offers to show its pictures: they need the image
    /// consent, `images.remote` is `ask` and was never answered yes.
    pub fn asks(&self) -> bool {
        self.asks
    }

    #[cfg_attr(not(feature = "net"), allow(dead_code))]
    pub fn set_asks(&mut self, asks: bool) {
        self.asks = asks;
    }

    /// No picture, for the view tests' contexts.
    #[cfg(test)]
    pub fn none() -> &'static Self {
        static NONE: std::sync::OnceLock<ShotImages> = std::sync::OnceLock::new();
        NONE.get_or_init(Self::default)
    }
}

/// The strip of `shots`: each one the window has a picture for, loading or
/// loaded, in the catalog's order, [`STRIP_MAX`] at most. One that failed
/// or was never asked for is left out, so an app with no picture to show
/// gets an empty strip: the page then draws no strip at all, never a row of
/// empty tiles.
pub fn strip(shots: &[Shot], images: &ShotImages, lang: &Lang) -> Vec<GalleryItem> {
    shots
        .iter()
        .filter_map(|shot| {
            let image = match images.get(&shot.url)? {
                RemoteImageState::Failed => return None,
                shown => shown.clone(),
            };
            Some(GalleryItem {
                image,
                description: shot
                    .caption
                    .get(lang)
                    .filter(|caption| !caption.is_empty())
                    .cloned(),
            })
        })
        .take(STRIP_MAX)
        .collect()
}

/// The description split for the page: its first list that reads as
/// highlights (between [`HIGHLIGHTS_MIN`] and [`HIGHLIGHTS_MAX`] items, each
/// at most [`HIGHLIGHT_CHARS_MAX`] characters and not empty), and the rest
/// without it. With no such list, no highlights and the whole description.
pub fn highlights(blocks: &[Block]) -> (Vec<String>, Vec<Block>) {
    let reads = |items: &[String]| {
        (HIGHLIGHTS_MIN..=HIGHLIGHTS_MAX).contains(&items.len())
            && items.iter().all(|item| {
                let len = item.trim().chars().count();
                len > 0 && len <= HIGHLIGHT_CHARS_MAX
            })
    };
    let at = blocks.iter().position(|block| match block {
        Block::Bullets(items) | Block::Numbered(items) => reads(items),
        Block::Paragraph(_) => false,
    });
    let Some(at) = at else {
        return (Vec::new(), blocks.to_vec());
    };
    let items = match &blocks[at] {
        Block::Bullets(items) | Block::Numbered(items) => items.clone(),
        Block::Paragraph(_) => Vec::new(),
    };
    let mut rest = blocks.to_vec();
    rest.remove(at);
    (items, rest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::Localized;

    fn shot(url: &str, caption: Option<&str>) -> Shot {
        Shot {
            url: url.to_string(),
            width: None,
            height: None,
            caption: caption
                .map(|text| Localized::untranslated(text.to_string()))
                .unwrap_or_default(),
        }
    }

    fn handle() -> RemoteImageState {
        RemoteImageState::Loaded(iced::widget::image::Handle::from_rgba(1, 1, vec![255; 4]))
    }

    fn en() -> Lang {
        "en".parse().unwrap()
    }

    #[test]
    fn a_page_with_no_picture_held_has_no_strip() {
        let shots = [shot("https://e.invalid/a.png", None)];
        // Never asked for (no consent, no loader): nothing.
        assert!(strip(&shots, &ShotImages::default(), &en()).is_empty());
        // Failed: nothing either, never a broken tile alone.
        let mut images = ShotImages::default();
        images.set(shots[0].url.clone(), RemoteImageState::Failed);
        assert!(strip(&shots, &images, &en()).is_empty());
        // No screenshot at all.
        assert!(strip(&[], &images, &en()).is_empty());
    }

    #[test]
    fn the_strip_keeps_the_shown_pictures_in_order_and_drops_the_failed() {
        let shots = [
            shot("https://e.invalid/1.png", Some("The main window")),
            shot("https://e.invalid/2.png", None),
            shot("https://e.invalid/3.png", Some("")),
            shot("https://e.invalid/4.png", None),
        ];
        let picture = handle();
        let mut images = ShotImages::default();
        images.set(shots[0].url.clone(), picture.clone());
        images.set(shots[1].url.clone(), RemoteImageState::Failed);
        images.set(shots[2].url.clone(), RemoteImageState::Loading);
        let strip = strip(&shots, &images, &en());
        assert_eq!(strip.len(), 2);
        assert_eq!(strip[0].image, picture);
        assert_eq!(strip[0].description.as_deref(), Some("The main window"));
        assert_eq!(strip[1].image, RemoteImageState::Loading);
        // An empty caption is no caption.
        assert_eq!(strip[1].description, None);
    }

    #[test]
    fn the_strip_shows_at_most_its_maximum() {
        let shots: Vec<Shot> = (0..STRIP_MAX + 3)
            .map(|at| shot(&format!("https://e.invalid/{at}.png"), None))
            .collect();
        let mut images = ShotImages::default();
        for shot in &shots {
            images.set(shot.url.clone(), handle());
        }
        assert_eq!(strip(&shots, &images, &en()).len(), STRIP_MAX);
    }

    #[test]
    fn the_first_short_list_becomes_the_highlights() {
        let list =
            |items: &[&str]| Block::Bullets(items.iter().map(|item| item.to_string()).collect());
        let blocks = vec![
            Block::Paragraph("What it is.".into()),
            list(&["Only one"]),
            list(&["Draw", "Paint", "Retouch"]),
            Block::Paragraph("More.".into()),
        ];
        let (shown, rest) = highlights(&blocks);
        assert_eq!(shown, ["Draw", "Paint", "Retouch"]);
        assert_eq!(
            rest,
            vec![
                Block::Paragraph("What it is.".into()),
                list(&["Only one"]),
                Block::Paragraph("More.".into()),
            ]
        );
        // Too long an item, too many items, an empty one: no highlights.
        let long = "x".repeat(HIGHLIGHT_CHARS_MAX + 1);
        let many: Vec<String> = (0..=HIGHLIGHTS_MAX).map(|at| at.to_string()).collect();
        for blocks in [
            vec![list(&["Short", &long])],
            vec![Block::Bullets(many)],
            vec![list(&["Short", "  "])],
            vec![Block::Paragraph("Only text.".into())],
        ] {
            assert_eq!(highlights(&blocks), (Vec::new(), blocks.clone()));
        }
    }
}
