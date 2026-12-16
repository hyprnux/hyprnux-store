//! The Offering and the App.
//!
//! An [`Offering`] is the atom: one concrete package in one source, with
//! its own state (available, or installed and why) and what that source
//! says about it ([`Listing`]). An [`App`] is only a grouping of Offerings
//! that share an identity: an id, the ids merged into it, a [`Kind`], and
//! its Offerings, sorted by key so that a grouping never depends on the
//! order it was built in. Which Offerings belong together is the merge's
//! decision, made on identifiers only; this module only holds the result.

use serde::{Deserialize, Serialize};

use super::key::PackageKey;
use super::localized::Localized;
use super::prefer::{main_offering, SourceOrder};
use crate::backend::pacman::conf::RepoOrder;
use crate::backend::types::InstallReason;
use crate::ident::{AppId, SourceId};

/// Where an app is shown. The flag that matters most is Application or
/// System: libraries, drivers, fonts and runtimes stay out of the app
/// lists. A Tool is an application for the terminal, listed after the apps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Application,
    Tool,
    System,
}

impl Kind {
    pub fn is_system(self) -> bool {
        self == Self::System
    }
}

/// One block of a description, plain text only: AppStream's markup
/// (`<p>`, `<ul>`, `<ol>`, inline `<em>` and `<code>`) becomes these.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Block {
    Paragraph(String),
    Bullets(Vec<String>),
    Numbered(Vec<String>),
}

/// What one source says about its package. A package with no AppStream
/// component has its package name as `name` and its one-line description
/// as `summary`, and nothing else.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Listing {
    /// The AppStream id this source gives the package, if any.
    pub component: Option<AppId>,
    pub name: Localized,
    pub summary: Localized,
    pub description: Localized<Vec<Block>>,
    pub developer: Localized,
    /// An SPDX expression, as the source writes it.
    pub license: Option<String>,
    /// freedesktop.org categories (`WebBrowser`).
    pub categories: Vec<String>,
    pub keywords: Localized<Vec<String>>,
    /// Its screenshots, the one to show first first, at most
    /// [`SHOTS_MAX`]: what a page may ask for, never fetched from here.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub screenshots: Vec<Shot>,
    /// The launcher files the component declares (`<launchable
    /// type="desktop-id">`), as written and in order: untrusted text, judged
    /// again as a [`DesktopFileName`](crate::ident::DesktopFileName) before
    /// it names a file.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub launchables: Vec<String>,
}

/// The most screenshots a [`Listing`] keeps.
pub const SHOTS_MAX: usize = 8;

/// One screenshot a source names: its picture's address and size, and what
/// it shows. The address is the catalog's untrusted text, as written: a
/// request checks it first, after the person's consent to remote images.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Shot {
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    #[serde(default, skip_serializing_if = "Localized::is_empty")]
    pub caption: Localized,
}

/// Whether an Offering is installed. Versions are the source's own strings,
/// shown as is; only the backend compares them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "lowercase", deny_unknown_fields)]
pub enum Status {
    Available {
        version: String,
    },
    Installed {
        version: String,
        reason: InstallReason,
        /// The version the source offers now: the same one when up to date,
        /// `None` when the source no longer offers the package.
        offered: Option<String>,
        /// The source updates it to `offered` with the rest of what waits,
        /// as it decides (pacman: [`InstalledRow::update`](crate::backend::pacman::index::InstalledRow::update)):
        /// what makes the card « Mettre à jour », never compared here.
        update: bool,
    },
}

/// One concrete package in one source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Offering {
    pub key: PackageKey,
    pub status: Status,
    /// What an install downloads, when the source says.
    pub download_bytes: Option<u64>,
    /// The other apps this same package holds (an office suite's programs):
    /// installing or removing one does it for all of them.
    pub siblings: Vec<AppId>,
    pub listing: Listing,
}

impl Offering {
    /// An Offering with no download size and no siblings.
    pub fn new(key: PackageKey, status: Status, listing: Listing) -> Self {
        Self {
            key,
            status,
            download_bytes: None,
            siblings: Vec::new(),
            listing,
        }
    }

    pub fn source(&self) -> SourceId {
        self.key.source()
    }

    pub fn is_installed(&self) -> bool {
        matches!(self.status, Status::Installed { .. })
    }
}

/// Why Offerings cannot form an [`App`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AppError {
    #[error("an app needs at least one offering")]
    NoOffering,
    #[error("the package {0:?} is offered twice")]
    DuplicateOffering(Box<PackageKey>),
}

/// A logical application: one to N Offerings that share an identity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "AppParts")]
pub struct App {
    id: AppId,
    aliases: Vec<AppId>,
    kind: Kind,
    offerings: Vec<Offering>,
}

/// An [`App`] as read back, checked by [`App::new`].
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AppParts {
    id: AppId,
    aliases: Vec<AppId>,
    kind: Kind,
    offerings: Vec<Offering>,
}

impl TryFrom<AppParts> for App {
    type Error = AppError;

    fn try_from(parts: AppParts) -> Result<Self, AppError> {
        App::new(parts.id, parts.aliases, parts.kind, parts.offerings)
    }
}

impl App {
    /// The grouping of `offerings` under `id`. The Offerings are sorted by
    /// key and the aliases (the other ids merged into this one) sorted,
    /// deduplicated and without `id`, so the same inputs in any order give
    /// the same App. No Offering, or one package twice, is refused.
    pub fn new(
        id: AppId,
        aliases: impl IntoIterator<Item = AppId>,
        kind: Kind,
        mut offerings: Vec<Offering>,
    ) -> Result<Self, AppError> {
        if offerings.is_empty() {
            return Err(AppError::NoOffering);
        }
        offerings.sort_by(|a, b| a.key.cmp(&b.key));
        if let Some(pair) = offerings.windows(2).find(|pair| pair[0].key == pair[1].key) {
            return Err(AppError::DuplicateOffering(Box::new(pair[0].key.clone())));
        }
        let mut aliases: Vec<AppId> = aliases.into_iter().filter(|alias| *alias != id).collect();
        aliases.sort();
        aliases.dedup();
        Ok(Self {
            id,
            aliases,
            kind,
            offerings,
        })
    }

    pub fn id(&self) -> &AppId {
        &self.id
    }

    pub fn aliases(&self) -> &[AppId] {
        &self.aliases
    }

    pub fn kind(&self) -> Kind {
        self.kind
    }

    /// Never empty, sorted by key.
    pub fn offerings(&self) -> &[Offering] {
        &self.offerings
    }

    pub fn installed(&self) -> impl Iterator<Item = &Offering> {
        self.offerings
            .iter()
            .filter(|offering| offering.is_installed())
    }

    pub fn is_installed(&self) -> bool {
        self.installed().next().is_some()
    }

    /// The Offering the main button follows (see [`main_offering`]). `repos`
    /// is `pacman.conf`'s repository order, when known.
    pub fn main_offering(
        &self,
        recommended: Option<SourceId>,
        order: &SourceOrder,
        repos: Option<&RepoOrder>,
    ) -> &Offering {
        main_offering(&self.offerings, recommended, order, repos)
            .expect("an app always has an offering")
    }
}
