//! The AppStream catalog reader: a collection (`<components>`, the format
//! distribution catalogs ship, such as Arch's
//! `/usr/share/swcatalog/xml/<repo>.xml.gz`), plain or gzip'd, streamed
//! into [`Component`]s. Nothing here opens a file, fetches a URL or starts a
//! process: [`parse`] reads what it is given.
//!
//! **Everything read is untrusted.** A catalog comes from a repository, from
//! a remote the person added, and later from the network. So:
//!
//! - **Bounded.** Every bound below is a named constant, set well above the
//!   real data (archlinux-appstream-data 20260910, `extra`: 29 MB of XML,
//!   1587 components). The decompressed size stops reading
//!   ([`Truncation::Size`]); a gzip that inflates past [`MAX_GZIP_RATIO`] is
//!   a bomb and refuses the document; one token (a tag, a text run) past
//!   [`MAX_TOKEN_BYTES`] refuses it too, since the XML reader would buffer
//!   it whole. The rest (depth, attributes, each field, each list, a
//!   component's own size) skip the one component that breaks them.
//! - **Plain XML only.** UTF-8 and nothing else, every byte checked as it
//!   streams; no DTD and no entity beyond the five predefined ones. A
//!   `<!DOCTYPE>` or a custom entity reference refuses the **document**: a
//!   DTD can redefine what any later text means, and a reference to an
//!   undeclared entity is a fatal error in XML 1.0 (§4.1, "Entity
//!   Declared"), which libxml2 (libappstream's reader) and GLib's markup
//!   parser refuse too; skipping one component would mean guessing where it
//!   ends, and two readers that guess differently see different components.
//!   Character
//!   references stay (`&#x2019;`), except to a character XML forbids. For the
//!   same reason any well-formedness error is the document's
//!   ([`CollectionError::Malformed`]). Input that ends early is not one: the
//!   components read so far are kept and the collection is
//!   [`Truncation::EndOfInput`].
//! - **Budgeted.** Each bound above caps one collection; the catalog keeps
//!   several, and a small document can retain far more than its size (a
//!   component costs its fixed footprint however short its XML is).
//!   [`parse_budgeted`] takes what each component keeps from one shared
//!   [`RetainedBudget`](crate::catalog::budget::RetainedBudget), and the
//!   first component that does not fit stops the reading
//!   ([`Truncation::Budget`]). [`parse`] is the same with a
//!   budget nothing exceeds. A budget that names a language
//!   (`RetainedBudget::keep_language`, what the Flatpak remotes are read
//!   with) drops the translations the store would not show before it counts:
//!   the bytes taken are the bytes kept, not the document's every language.
//! - **One bad component costs only itself.** A component with no id, an id
//!   [`AppId`] refuses, a bad structure (a second `<id>`, an element inside a
//!   text field) or a field over its bound is skipped and counted by
//!   [`SkipReason`]; a bad value inside a good component (a refused
//!   `xml:lang`, an icon that breaks the icon rules) is dropped and counted
//!   by [`DropReason`].
//! - **Paths and URLs stay typed.** URLs are [`RawUrl`]s, never fetched
//!   here; icons are [`Icon`]s whose names are one path component and whose
//!   local paths are relative to a folder the caller trusts ([`icon`] has
//!   the resolver's contract).
//!
//! Localized fields repeat per `xml:lang` and become [`Localized`] values
//! (the untranslated one is `C`). The description is a small rich-text
//! model ([`RichText`]), never markup.
//!
//! Mapping into Apps (merging, classification) is the next layer;
//! [`Component::listing`] gives the fields a [`Listing`] already has.
//!
//! [`AppId`]: crate::ident::AppId
//! [`Localized`]: super::Localized
//! [`Listing`]: super::Listing

mod component;
pub mod icon;
mod input;
mod parser;
mod rich;

#[cfg(test)]
mod tests;

use std::io;
use std::sync::Arc;

pub use component::{
    Component, ComponentKind, ContentRating, DesktopId, ImageKind, OriginName, RawUrl, Screenshot,
    ScreenshotImage, Urls,
};
pub use icon::{
    CachedIcon, CachedIcons, Icon, IconDir, IconName, IconTree, LocalIcon, Origin, RemoteIcon,
};
pub use parser::{parse, parse_budgeted};
pub use rich::{Inline, RichBlock, RichText};

/// The most bytes one collection decompresses to (Arch's `extra` is 29 MB):
/// reading stops there and the collection is [`Truncation::Size`].
pub const MAX_DECOMPRESSED_BYTES: u64 = 128 * 1024 * 1024;
/// The most a gzip'd collection may inflate, decompressed bytes per
/// compressed byte, once past [`GZIP_RATIO_FLOOR`]. Real AppStream XML
/// inflates about 4 times (Arch's `extra`: 8 MB to 29 MB); deflate tops out
/// near 1000, so a bomb is refused within its first megabyte.
pub const MAX_GZIP_RATIO: u64 = 100;
/// The decompressed size from which [`MAX_GZIP_RATIO`] is checked: a tiny
/// file can have any ratio.
pub const GZIP_RATIO_FLOOR: u64 = 1024 * 1024;
/// The longest single token (a tag with its attributes, a text run, a
/// comment): the XML reader buffers one whole, so once it has read this
/// much past the last token's end, plus its 64 KiB read buffer, the
/// document is refused. The longest real text run is about 9 KB.
pub const MAX_TOKEN_BYTES: u64 = 1024 * 1024;
/// The deepest element, `<components>` being 1 (the real data reaches 8, in
/// release notes).
pub const MAX_COMPONENT_DEPTH: usize = 16;
/// The deepest element anywhere in the document: past it the document is
/// refused, since the XML reader keeps every open element's name. Inside a
/// component, [`MAX_COMPONENT_DEPTH`] skips the component long before.
pub const MAX_DOCUMENT_DEPTH: usize = 256;
/// The most attributes on one element (the real data has 4 at most).
pub const MAX_ATTRIBUTES: usize = 16;
/// The longest attribute value, in bytes (the longest real one is 75).
pub const MAX_ATTRIBUTE_BYTES: usize = 1024;
/// The longest short text field, in bytes, after whitespace is collapsed:
/// id, name, summary, developer, caption, category, keyword, package name,
/// bundle, license, launchable, icon, content attribute. The longest real
/// one is a 489-byte keyword.
pub const MAX_TEXT_BYTES: usize = 2048;
/// The longest URL (homepage, screenshot image, remote icon), in bytes (the
/// longest real one is 164).
pub const MAX_URL_BYTES: usize = 2048;
/// The longest description in one language, in bytes of text (the longest
/// real one is 8.9 KB).
pub const MAX_DESCRIPTION_BYTES: usize = 64 * 1024;
/// The most paragraphs and list items in one description (the real data has
/// 77 at most).
pub const MAX_DESCRIPTION_BLOCKS: usize = 256;
/// The most bytes of XML one component spans (the largest real one is
/// 572 KB, mostly translated release notes).
pub const MAX_COMPONENT_BYTES: u64 = 4 * 1024 * 1024;
/// The most components read from one collection (Arch's `extra` has 1587):
/// reading stops there and the collection is [`Truncation::Components`].
pub const MAX_COMPONENTS: usize = 50_000;
/// The most values of one localized field, the untranslated one included
/// (a real field has 111 at most; the whole Arch data has 355 tags).
pub const MAX_VARIANTS: usize = 512;
/// The most screenshots of one component (the real data has 16 at most).
pub const MAX_SCREENSHOTS: usize = 32;
/// The most keywords of one component, all languages together (the real
/// data has 2043 at most, in about a hundred languages).
pub const MAX_KEYWORDS: usize = 8192;
/// The most items of each small list of one component: package names,
/// bundles, icons, categories, launchables, URLs, the content rating's
/// attributes, a screenshot's images (the real data has 28 at most, the
/// content attributes of OARS 1.1).
pub const MAX_ITEMS: usize = 64;
/// The most `<provides><id>` of one component, when they are read
/// ([`Origin::with_provides`]; Flathub's data has 5 at most, Arch's 4 in
/// 2026-11). More skips the component. Each must be an
/// [`AppId`](crate::ident::AppId), so at most 255 bytes.
pub const MAX_PROVIDES: usize = 16;
/// The widest or tallest image or icon kept, in pixels.
pub const MAX_SIDE_PX: u32 = 16_384;
/// The largest icon scale kept (the real data has 2).
pub const MAX_ICON_SCALE: u32 = 8;

/// A collection, read.
#[derive(Debug)]
pub struct Collection {
    /// The document's own `origin` attribute, when it is one plain name: the
    /// folder its cached icons are in (`/usr/share/swcatalog/icons/<origin>/`).
    pub origin: Option<OriginName>,
    /// The tree it was read from (the caller's [`Origin`]).
    pub tree: IconTree,
    pub components: Vec<Component>,
    /// Components left out, by reason, in [`SkipReason`] order; only reasons
    /// that happened.
    pub skipped: Vec<(SkipReason, usize)>,
    /// Values left out of components that were kept, the same way.
    pub dropped: Vec<(DropReason, usize)>,
    /// Why reading stopped before the end of the document, if it did.
    pub truncated: Option<Truncation>,
}

impl Collection {
    pub fn skipped(&self, reason: SkipReason) -> usize {
        tally_get(&self.skipped, reason)
    }

    pub fn dropped(&self, reason: DropReason) -> usize {
        tally_get(&self.dropped, reason)
    }

    /// How many components of each kind were kept, in [`ComponentKind`] order.
    pub fn kinds(&self) -> Vec<(ComponentKind, usize)> {
        let mut kinds = Tally::default();
        for component in &self.components {
            kinds.add(component.kind);
        }
        kinds.into_vec()
    }
}

fn tally_get<K: PartialEq>(tally: &[(K, usize)], key: K) -> usize {
    tally
        .iter()
        .find(|(found, _)| *found == key)
        .map_or(0, |(_, count)| *count)
}

/// Counts by key, kept sorted.
#[derive(Debug)]
struct Tally<K>(std::collections::BTreeMap<K, usize>);

impl<K> Default for Tally<K> {
    fn default() -> Self {
        Self(std::collections::BTreeMap::new())
    }
}

impl<K: Ord> Tally<K> {
    fn add(&mut self, key: K) {
        self.add_n(key, 1);
    }

    fn add_n(&mut self, key: K, count: usize) {
        if count > 0 {
            *self.0.entry(key).or_insert(0) += count;
        }
    }

    fn into_vec(self) -> Vec<(K, usize)> {
        self.0.into_iter().collect()
    }
}

/// Why a component was left out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SkipReason {
    /// No `<id>`, or an empty one.
    MissingId,
    /// An id [`AppId`](crate::ident::AppId) refuses (`blobby`, no domain).
    BadId,
    /// A `merge` component, which changes others instead of being one.
    Merge,
    /// A second `<id>`, or an element inside a text field.
    Structure,
    /// An element deeper than [`MAX_COMPONENT_DEPTH`].
    Depth,
    /// An element with more than [`MAX_ATTRIBUTES`] attributes, or one over
    /// [`MAX_ATTRIBUTE_BYTES`].
    Attributes,
    /// A text field over [`MAX_TEXT_BYTES`], a URL over [`MAX_URL_BYTES`] or
    /// a description over [`MAX_DESCRIPTION_BYTES`].
    FieldLength,
    /// A description over [`MAX_DESCRIPTION_BLOCKS`].
    DescriptionBlocks,
    /// A localized field over [`MAX_VARIANTS`].
    Variants,
    /// Over [`MAX_SCREENSHOTS`].
    Screenshots,
    /// Over [`MAX_KEYWORDS`].
    Keywords,
    /// A small list over [`MAX_ITEMS`], or over [`MAX_PROVIDES`].
    Items,
    /// Over [`MAX_COMPONENT_BYTES`].
    ComponentBytes,
    /// The input ended, or reading stopped, inside it.
    Truncated,
}

/// Why a value of a kept component was left out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DropReason {
    /// A localized entry whose `xml:lang` [`Lang`](super::Lang) refuses, or a
    /// second value for one language.
    Language,
    /// A translated element inside a description (`<p xml:lang>`): the
    /// collection format translates the whole `<description>`.
    NestedTranslation,
    /// A stock or cached icon whose name is not one plain path component.
    IconName,
    /// A local icon outside the origin's icon folders, or a path that is not
    /// absolute and plain (`..`).
    IconPath,
    /// A cached icon without a valid size, or an icon of an unknown type.
    IconShape,
    /// A `<pkgname>` [`PackageName`](crate::ident::PackageName) refuses.
    PackageName,
    /// A `<bundle>` that is not a valid Flatpak ref, or of another type.
    Bundle,
    /// A desktop-id launchable that is not one plain file name.
    DesktopId,
    /// A `<provides><id>` [`AppId`](crate::ident::AppId) refuses.
    Provided,
    /// The collection's `origin` attribute, when it is not one plain name.
    Origin,
}

/// Why reading stopped before the document's end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Truncation {
    /// [`MAX_DECOMPRESSED_BYTES`] was reached.
    Size,
    /// [`MAX_COMPONENTS`] were read.
    Components,
    /// A component did not fit the [`RetainedBudget`] the reader was given
    /// ([`parse_budgeted`]): it and the rest of the document are left out,
    /// and nothing is counted for them (not in [`Collection::skipped`]
    /// either, since reading stopped before them).
    ///
    /// [`RetainedBudget`]: crate::catalog::budget::RetainedBudget
    Budget,
    /// The input ended before `</components>`.
    EndOfInput,
}

/// A problem with the whole document: nothing of it is kept.
#[derive(Debug, thiserror::Error)]
pub enum CollectionError {
    #[error("the catalog cannot be read: {0}")]
    Io(Arc<io::Error>),
    #[error("the catalog is not a valid gzip stream: {0}")]
    Gzip(Arc<io::Error>),
    #[error("the catalog inflates more than {MAX_GZIP_RATIO} times: a gzip bomb")]
    Bomb,
    #[error("the catalog has a document type declaration")]
    Doctype,
    #[error("the catalog references an entity other than the five predefined ones")]
    Entity,
    #[error("the catalog is not UTF-8, or holds a character XML forbids")]
    Encoding,
    #[error("the catalog holds a token over {MAX_TOKEN_BYTES} bytes")]
    TokenTooLong,
    /// Elements nested past [`MAX_DOCUMENT_DEPTH`], or the root's attributes
    /// past [`MAX_ATTRIBUTES`] or [`MAX_ATTRIBUTE_BYTES`].
    #[error("the catalog breaks a bound: {0}")]
    Bound(&'static str),
    #[error("the catalog is not well-formed XML: {0}")]
    Malformed(String),
    #[error("the catalog is not an AppStream collection: {0}")]
    NotACollection(&'static str),
}
