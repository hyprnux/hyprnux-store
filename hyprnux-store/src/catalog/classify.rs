//! Where an app is listed: the [`Kind`] of a package, from what is known
//! about it, and the rule that decided ([`Reason`]).
//!
//! The rules are those of `docs/architecture.md` section 2c ("Kinds"), tried
//! in order, the first match wins. [`classify`] is pure: it reads a
//! [`Signals`] value that the caller has built (the AppStream component, the
//! desktop files already read by [`super::desktop::parse`], the file facts
//! of the package) and always answers, so no package is left without a kind.
//! Reading the files themselves is the caller's job, not this module's.
//!
//! Where the rules leave a choice, the narrower one keeps an odd package out
//! of the Applications list:
//!
//! - A desktop file counts as a launcher only when the session's launcher
//!   would list it ([`DesktopEntry::launchable`]): a hidden or other-desktop
//!   entry is none. Such a file still stops the "no desktop file" clause of
//!   rule 4: the package has a desktop file, so it is no Tool by its programs.
//! - One terminal launcher among several makes the package a Tool: a
//!   package that also ships a graphical entry is not sorted as an app.
//! - The `/usr/bin` clause of rule 4 needs the package to be installed on
//!   purpose. Taken alone it would make glibc, GTK, Qt or python, installed
//!   only because something needs them, a Tool.
//! - The `-debug` skip comes first among the rules for a package without
//!   AppStream, before rule 4 and rule 6, and holds for every source.
//! - Rule 2 and rule 3 trust the AppStream type as written: a
//!   `desktop-application` with a hidden desktop file is still an app. The
//!   person's own correction, kept apart, is what fixes such a case.

use super::appstream::ComponentKind;
use super::desktop::DesktopEntry;
use super::model::Kind;
use crate::backend::types::InstallReason;
use crate::i18n::keys::{self, Key};
use crate::i18n::I18n;
use crate::ident::{AppId, FlatpakKind};

#[cfg(test)]
mod tests;

/// Where a package comes from, as far as the rules care. AppImage and apt
/// have no rule yet, so they have no value here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Pacman,
    Aur,
    Flatpak(FlatpakKind),
    Snap,
}

/// What the AppStream component says: its type, and for an add-on the ids
/// it extends (the pages it shows on, besides the system components; the
/// kind is the same either way).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppStream {
    pub kind: ComponentKind,
    pub extends: Vec<AppId>,
}

/// Everything the rules look at, for one package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signals {
    /// The editorial data's `kind`, which comes before everything.
    pub editorial: Option<Kind>,
    /// The package's AppStream component; `None` when it has none.
    pub appstream: Option<AppStream>,
    pub source: Source,
    /// `None` when the package is not installed.
    pub installed: Option<InstallReason>,
    /// The package's desktop files (the local ones once it is installed, a
    /// snap's).
    pub desktop_files: Vec<DesktopEntry>,
    /// The package ships files under `/usr/bin`.
    pub ships_usr_bin: bool,
    /// A `-debug` package ([`is_debug_package`]).
    pub debug_package: bool,
    /// The package is tied to a catalog identity (an AppStream component, an
    /// editorial alias, a Flatpak or snap id). Only an AUR package that is
    /// not can be a community app. The builders set it from what they hold:
    /// the merge for a component (yes) or a lone pacman package (no), the
    /// Flatpak link for a Flatpak app (yes), [`Signals::community`] for the
    /// AUR's items.
    pub mapped: bool,
}

impl Signals {
    /// Nothing known about a mapped package of `source`: not installed, no
    /// editorial kind, no AppStream, no desktop file, no `/usr/bin` file.
    pub fn new(source: Source) -> Self {
        Self {
            editorial: None,
            appstream: None,
            source,
            installed: None,
            desktop_files: Vec::new(),
            ships_usr_bin: false,
            debug_package: false,
            mapped: true,
        }
    }

    /// An item of the AUR's list: never installed there (an
    /// installed package is pacman's), with no component, desktop file or
    /// editorial kind; `mapped` when a catalog identity names it.
    pub fn community(mapped: bool) -> Self {
        Self {
            mapped,
            ..Self::new(Source::Aur)
        }
    }

    /// A component of AppStream type `kind` and nothing else: rules 2 to 5
    /// decide from the type alone.
    pub fn appstream_only(kind: ComponentKind) -> Self {
        Self {
            appstream: Some(AppStream {
                kind,
                extends: Vec::new(),
            }),
            ..Self::new(Source::Pacman)
        }
    }
}

/// Whether `name` is a debug package (`firefox-debug`): `-debug` after at
/// least one character.
pub fn is_debug_package(name: &str) -> bool {
    name.strip_suffix("-debug")
        .is_some_and(|rest| !rest.is_empty())
}

/// Defines [`Reason`] and its lists from one table: the variant, its short
/// id (the one the reference cases name) and the Advanced sentence's key.
macro_rules! reasons {
    ($($(#[$doc:meta])* $variant:ident = $id:literal, $key:ident;)*) => {
        /// The rule that decided a [`Kind`].
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum Reason {
            $($(#[$doc])* $variant,)*
        }

        impl Reason {
            /// Every reason, in the order of the rules.
            pub const ALL: &[Reason] = &[$(Reason::$variant),*];

            /// The short, stable name (`appstream_application`).
            pub fn id(self) -> &'static str {
                match self {
                    $(Reason::$variant => $id,)*
                }
            }

            /// The Advanced sentence that says it.
            pub fn key(self) -> Key {
                match self {
                    $(Reason::$variant => keys::$key,)*
                }
            }
        }
    };
}

reasons! {
    /// Rule 1: the editorial data names a kind.
    Editorial = "editorial", CATALOG_ADVANCED_SORTED_EDITORIAL;
    /// Rule 2: AppStream says `desktop-application` or `web-application`.
    AppStreamApplication = "appstream_application", CATALOG_ADVANCED_SORTED_APPSTREAM_APPLICATION;
    /// Rule 3: AppStream says `addon`.
    Addon = "addon", CATALOG_ADVANCED_SORTED_ADDON;
    /// Rule 4: AppStream says `console-application`.
    ConsoleApplication = "console_application", CATALOG_ADVANCED_SORTED_CONSOLE_APPLICATION;
    /// Rule 4: an installed package with no AppStream whose launcher opens a
    /// text window (`Terminal=true`).
    TerminalDesktopFile = "terminal_desktop_file", CATALOG_ADVANCED_SORTED_TERMINAL_DESKTOP_FILE;
    /// Rule 4: a package installed on purpose, with no AppStream and no
    /// desktop file, that ships files under `/usr/bin`.
    BinariesWithoutDesktopFile = "binaries_without_desktop_file", CATALOG_ADVANCED_SORTED_BINARIES_WITHOUT_DESKTOP_FILE;
    /// Rule 5: any other AppStream type (font, runtime, driver, input
    /// method, a component with no type...).
    OtherAppStreamType = "other_appstream_type", CATALOG_ADVANCED_SORTED_OTHER_APPSTREAM_TYPE;
    /// Rule 6: a `-debug` package, left out of the apps.
    DebugPackage = "debug_package", CATALOG_ADVANCED_SORTED_DEBUG_PACKAGE;
    /// Rule 6: an installed package with no AppStream that has a launchable
    /// desktop file.
    LaunchableDesktopFile = "launchable_desktop_file", CATALOG_ADVANCED_SORTED_LAUNCHABLE_DESKTOP_FILE;
    /// Rule 6: a Flatpak app with no AppStream.
    FlatpakApp = "flatpak_app", CATALOG_ADVANCED_SORTED_FLATPAK_APP;
    /// Rule 6: a snap with a launchable desktop file.
    SnapWithDesktopFile = "snap_with_desktop_file", CATALOG_ADVANCED_SORTED_SNAP_WITH_DESKTOP_FILE;
    /// Rule 6: an AUR package that is mapped to nothing and not installed
    /// yet; it is sorted again once installed.
    UnmappedCommunityPackage = "unmapped_community_package", CATALOG_ADVANCED_SORTED_UNMAPPED_COMMUNITY_PACKAGE;
    /// Rule 6, last: nothing above matched.
    OtherSystemComponent = "other_system_component", CATALOG_ADVANCED_SORTED_OTHER_SYSTEM_COMPONENT;
}

impl Reason {
    /// The Advanced sentence, in the language of `i18n`.
    pub fn text(self, i18n: &I18n) -> String {
        i18n.t(self.key())
    }
}

/// A package's kind and the rule behind it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Classification {
    pub kind: Kind,
    pub reason: Reason,
}

impl Classification {
    fn new(kind: Kind, reason: Reason) -> Self {
        Self { kind, reason }
    }
}

/// The kind of a package: rules 1 to 6, first match wins.
pub fn classify(signals: &Signals) -> Classification {
    if let Some(kind) = signals.editorial {
        return Classification::new(kind, Reason::Editorial);
    }
    match &signals.appstream {
        Some(appstream) => by_appstream(appstream.kind),
        None => by_package(signals),
    }
}

/// Rules 2 to 5, for a package that has a component. Every type is named,
/// so a new one must be decided here.
fn by_appstream(kind: ComponentKind) -> Classification {
    use ComponentKind::*;
    match kind {
        DesktopApplication | WebApplication => {
            Classification::new(Kind::Application, Reason::AppStreamApplication)
        }
        Addon => Classification::new(Kind::System, Reason::Addon),
        ConsoleApplication => Classification::new(Kind::Tool, Reason::ConsoleApplication),
        Runtime | Font | Codec | InputMethod | Firmware | Driver | Localization | Service
        | Repository | OperatingSystem | IconTheme | Generic | Unknown => {
            Classification::new(Kind::System, Reason::OtherAppStreamType)
        }
    }
}

/// The second half of rule 4 and rule 6, for a package with no component.
fn by_package(signals: &Signals) -> Classification {
    if signals.debug_package {
        return Classification::new(Kind::System, Reason::DebugPackage);
    }
    if let Some(reason) = signals.installed {
        if signals.desktop_files.iter().any(DesktopEntry::terminal_app) {
            return Classification::new(Kind::Tool, Reason::TerminalDesktopFile);
        }
        if signals.desktop_files.is_empty()
            && signals.ships_usr_bin
            && reason == InstallReason::Explicit
        {
            return Classification::new(Kind::Tool, Reason::BinariesWithoutDesktopFile);
        }
    }

    // A launcher that opens a window of its own (rule 4 took the others).
    // The source's own rule is tried first, so an installed Flatpak app or
    // snap says what it is rather than that it has a launcher; the kind is
    // the same.
    let window = signals
        .desktop_files
        .iter()
        .any(|entry| entry.launchable() && !entry.terminal);
    if signals.source == Source::Flatpak(FlatpakKind::App) {
        return Classification::new(Kind::Application, Reason::FlatpakApp);
    }
    if signals.source == Source::Snap && window {
        return Classification::new(Kind::Application, Reason::SnapWithDesktopFile);
    }
    if signals.installed.is_some() && window {
        return Classification::new(Kind::Application, Reason::LaunchableDesktopFile);
    }
    if signals.source == Source::Aur && signals.installed.is_none() && !signals.mapped {
        return Classification::new(Kind::Application, Reason::UnmappedCommunityPackage);
    }
    Classification::new(Kind::System, Reason::OtherSystemComponent)
}
