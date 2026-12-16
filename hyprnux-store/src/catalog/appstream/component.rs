//! What one component holds, once read.

use std::fmt;

use super::super::classify::{classify, Signals};
use super::super::localized::Localized;
use super::super::model::{Kind, Listing, Shot, SHOTS_MAX};
use super::icon::{plain_component, Icon, PathRefusal, ICON_NAME_MAX};
use super::rich::RichText;
use crate::catalog::Lang;
use crate::ident::{AppId, FlatpakRef, PackageName};

/// A component's `type`, from AppStream's closed list; a missing type is
/// `generic`, an unknown one [`ComponentKind::Unknown`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ComponentKind {
    DesktopApplication,
    ConsoleApplication,
    WebApplication,
    Addon,
    Runtime,
    Font,
    Codec,
    InputMethod,
    Firmware,
    Driver,
    Localization,
    Service,
    Repository,
    OperatingSystem,
    IconTheme,
    Generic,
    Unknown,
}

impl ComponentKind {
    pub(in crate::catalog) fn parse(text: Option<&str>) -> Self {
        match text {
            None | Some("generic") => Self::Generic,
            Some("desktop-application" | "desktop") => Self::DesktopApplication,
            Some("console-application") => Self::ConsoleApplication,
            Some("web-application") => Self::WebApplication,
            Some("addon") => Self::Addon,
            Some("runtime") => Self::Runtime,
            Some("font") => Self::Font,
            Some("codec") => Self::Codec,
            Some("inputmethod") => Self::InputMethod,
            Some("firmware") => Self::Firmware,
            Some("driver") => Self::Driver,
            Some("localization") => Self::Localization,
            Some("service") => Self::Service,
            Some("repository") => Self::Repository,
            Some("operating-system") => Self::OperatingSystem,
            Some("icon-theme") => Self::IconTheme,
            Some(_) => Self::Unknown,
        }
    }

    /// Whether this is a program the person runs: a desktop, console or web
    /// application.
    pub fn is_application(self) -> bool {
        matches!(
            self,
            Self::DesktopApplication | Self::ConsoleApplication | Self::WebApplication
        )
    }

    /// Where the store lists a component of this type (`docs/architecture.md`
    /// 2c, Kinds, rules 2 to 5), by the one classifier. It knows the AppStream
    /// type alone: editorial data, which may override it, and the package's
    /// own facts are for [`classify`] itself.
    pub fn catalog_kind(self) -> Kind {
        classify(&Signals::appstream_only(self)).kind
    }
}

/// A URL as the catalog wrote it, at most
/// [`MAX_URL_BYTES`](super::MAX_URL_BYTES): never fetched or opened by the
/// reader, and not checked beyond its length. Whoever loads one checks its
/// scheme and host first (`docs/architecture.md`, Media and Network).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawUrl(String);

impl RawUrl {
    pub(super) fn new(text: String) -> Self {
        Self(text)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A collection's `origin`: one plain name (`archlinux-arch-extra`), so it
/// can name a folder. ASCII letters, digits and `_ . -`, not starting with
/// `.` or `-`, at most [`ICON_NAME_MAX`] bytes.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct OriginName(String);

impl OriginName {
    pub fn new(text: &str) -> Result<Self, PathRefusal> {
        plain_component(text, ICON_NAME_MAX)?;
        if text.starts_with(['.', '-'])
            || !text
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
        {
            return Err(PathRefusal::BadChar);
        }
        Ok(Self(text.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for OriginName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A desktop-id launchable (`firefox.desktop`): a file name only, one plain
/// path component, since it will name a file under the applications
/// folders.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopId(String);

impl DesktopId {
    pub fn new(text: &str) -> Result<Self, PathRefusal> {
        plain_component(text, ICON_NAME_MAX)?;
        Ok(Self(text.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A screenshot image's role.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageKind {
    Source,
    Thumbnail,
}

/// One image of a screenshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScreenshotImage {
    pub kind: ImageKind,
    pub url: RawUrl,
    pub width: Option<u32>,
    pub height: Option<u32>,
    /// The language the image shows, when it is a translated one.
    pub lang: Option<Lang>,
}

/// One `<screenshot>`. Videos are not read.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Screenshot {
    /// `type="default"`: the one to show first.
    pub default: bool,
    pub caption: Localized,
    pub images: Vec<ScreenshotImage>,
}

/// The URLs kept, the first of each type; the others (`translate`,
/// `faq`…) are not read. `vcs-browser` is never shown: only compared, as
/// the homepage is, to link an AUR package to its app.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Urls {
    pub homepage: Option<RawUrl>,
    pub bugtracker: Option<RawUrl>,
    pub help: Option<RawUrl>,
    pub donation: Option<RawUrl>,
    pub vcs_browser: Option<RawUrl>,
}

/// `<content_rating>`, raw: its type (`oars-1.1`) and each attribute's id
/// and value as written, each at most
/// [`MAX_TEXT_BYTES`](super::MAX_TEXT_BYTES), at most
/// [`MAX_ITEMS`](super::MAX_ITEMS) of them. Reading them is a later layer's.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ContentRating {
    pub kind: Option<String>,
    pub attributes: Vec<(String, String)>,
}

/// One component, read and bounded.
#[derive(Debug, Clone, PartialEq)]
pub struct Component {
    pub id: AppId,
    pub kind: ComponentKind,
    /// The packages that hold it (`<pkgname>`).
    pub packages: Vec<PackageName>,
    /// Its Flatpak refs (`<bundle type="flatpak">`).
    pub bundles: Vec<FlatpakRef>,
    pub name: Localized,
    pub summary: Localized,
    pub description: Localized<RichText>,
    /// `<developer><name>`, else the older `<developer_name>`.
    pub developer: Localized,
    pub icons: Vec<Icon>,
    pub screenshots: Vec<Screenshot>,
    /// freedesktop.org categories (`WebBrowser`), as written.
    pub categories: Vec<String>,
    pub keywords: Localized<Vec<String>>,
    /// `<project_license>`, an SPDX expression as written.
    pub license: Option<String>,
    /// Desktop-id launchables.
    pub launchables: Vec<DesktopId>,
    /// `<provides><id>`, the ids the app was known by: read only when the
    /// caller asks ([`super::Origin::with_provides`]), else empty.
    pub provides: Vec<AppId>,
    pub urls: Urls,
    pub content_rating: Option<ContentRating>,
}

impl Component {
    /// The fields the catalog's [`Listing`] has, for the Offering of a
    /// package that holds this component.
    /// Keeps only the text [`Localized::get`] can give for `lang`, in every
    /// localized field (see [`Localized::retain_for`]).
    pub fn retain_language(&mut self, lang: &Lang) {
        self.name.retain_for(lang);
        self.summary.retain_for(lang);
        self.description.retain_for(lang);
        self.developer.retain_for(lang);
        self.keywords.retain_for(lang);
        for screenshot in &mut self.screenshots {
            screenshot.caption.retain_for(lang);
        }
    }

    pub fn listing(&self) -> Listing {
        Listing {
            component: Some(self.id.clone()),
            name: self.name.clone(),
            summary: self.summary.clone(),
            description: self.description.map(RichText::to_blocks),
            developer: self.developer.clone(),
            license: self.license.clone(),
            categories: self.categories.clone(),
            keywords: self.keywords.clone(),
            screenshots: self
                .screenshots
                .iter()
                .filter_map(Screenshot::shot)
                .take(SHOTS_MAX)
                .collect(),
            launchables: self
                .launchables
                .iter()
                .map(|desktop| desktop.as_str().to_string())
                .collect(),
        }
    }
}

/// The width a page's screenshot is drawn at, about: the picture asked for
/// is the smallest at least this wide.
pub const SHOT_WIDTH: u32 = 624;

impl Screenshot {
    /// The picture a page shows of this screenshot: of its untranslated
    /// images (all of them when every one is translated), the smallest
    /// thumbnail at least [`SHOT_WIDTH`] wide, else the source image, else
    /// the widest thumbnail. `None` when it has no image.
    pub fn shot(&self) -> Option<Shot> {
        let plain: Vec<&ScreenshotImage> = self
            .images
            .iter()
            .filter(|image| image.lang.is_none())
            .collect();
        let images = if plain.is_empty() {
            self.images.iter().collect()
        } else {
            plain
        };
        let thumbnails = || {
            images
                .iter()
                .copied()
                .filter(|image| image.kind == ImageKind::Thumbnail)
        };
        let image = thumbnails()
            .filter(|image| image.width.is_some_and(|width| width >= SHOT_WIDTH))
            .min_by_key(|image| image.width)
            .or_else(|| {
                images
                    .iter()
                    .copied()
                    .find(|image| image.kind == ImageKind::Source)
            })
            .or_else(|| thumbnails().max_by_key(|image| image.width))?;
        Some(Shot {
            url: image.url.as_str().to_string(),
            width: image.width,
            height: image.height,
            caption: self.caption.clone(),
        })
    }
}
