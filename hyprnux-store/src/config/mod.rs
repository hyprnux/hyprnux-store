//! The store's own settings: `$XDG_CONFIG_HOME/hyprnux/store.json` (else
//! `~/.config/hyprnux/store.json`, where Settings writes it) read tolerantly,
//! then the administrator's locks applied on top. Free of iced; a screen
//! asks [`watch::ConfigCell::current`] (kept up to date by
//! [`watch::ConfigWatcher`]).
//!
//! **Tolerant.** A missing file is the defaults; a value that is not what its
//! key takes falls back to that key's default, counted in [`Problems`] for
//! Advanced; an unreadable, oversized, non-JSON or non-object file is the
//! defaults with its reason; unknown keys are ignored. Nothing here fails a
//! load.
//!
//! **Locked by the store itself.** Settings only greys a locked control; the
//! file can still be edited by hand, written by another page, or by a debug
//! Settings given other pages with `--settings-dir`. So every read of
//! `store.json` ends with the locks of `/etc/hyprnux/store-locks.json`, else
//! `/usr/lib/hyprnux/store-locks.json` (the first that exists, whole), read by
//! `hyprnux-policy`: a locked value always wins. A lock file that exists but
//! cannot be used fails closed: every lockable key takes its built-in default,
//! whatever `store.json` or the other lock file says, and the reason is kept
//! ([`LockState::Unusable`]).
//!
//! **Followed by inotify, never by a timer**: [`watch::ConfigWatcher`] re-reads when
//! `store.json` or either lock file changes.

mod load;
// The root helper reads the locks with the same table.
pub(crate) mod schema;
pub mod watch;

#[cfg(test)]
pub(crate) mod fixture;
#[cfg(test)]
mod tests;
// The shared vectors' runner, which the helper's tests run too.
#[cfg(test)]
pub(crate) mod vectors;

use std::collections::BTreeSet;
use std::io;
use std::path::Path;

use serde::{Serialize, Serializer};

use crate::autoupdate::schedule::{Frequency, Hm, MonthDay, Schedule, Weekday};
use crate::catalog::community::VariantKind;
use crate::catalog::prefer::SourceOrder;
use crate::ident::{FlatpakInstallation, SourceId};

pub use load::ConfigSource;
#[cfg_attr(not(test), expect(unused_imports))] // the tests' key table
pub use schema::KEYS;

/// The settings, as `store.json` nests them (and in `Serialize` form,
/// exactly that nesting).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StoreConfig {
    pub sources: SourcesConfig,
    pub updates: UpdatesConfig,
    pub images: ImagesConfig,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SourcesConfig {
    #[serde(serialize_with = "order_as_ids")]
    pub order: SourceOrder,
    pub pacman: Toggle,
    pub flatpak: FlatpakConfig,
    pub appimage: Toggle,
    pub snap: Toggle,
    pub aur: AurConfig,
    pub apt: Toggle,
}

/// A source with nothing but an on/off switch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Toggle {
    pub enabled: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct FlatpakConfig {
    pub enabled: bool,
    /// Who an app is installed for: everyone (the system installation, by
    /// default) or only the person. An account outside `wheel`
    /// installs for itself whatever this says (`crate::admin`).
    pub scope: FlatpakInstallation,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AurConfig {
    /// Shows the AUR's apps and lets the person install them (the review,
    /// then the build under the person's own account). It also shows the
    /// AUR's apps in search, whatever `browse` says: see
    /// [`EffectiveConfig::aur_shown`].
    pub enabled: bool,
    /// Shows the AUR's apps in Advanced search results and app pages, read
    /// only: it never installs, builds or updates anything. `enabled`
    /// shows them too, so this only matters with `enabled` off.
    pub browse: bool,
    /// The build script is always reviewed before a build: on, the review
    /// shows the whole script rather than its summary.
    pub show_build_script: bool,
    /// The warning that the app comes from the community and is not
    /// checked is shown before every download and install of an AUR app.
    /// Off, only the confirmation before the administrator's password
    /// remains, which no setting turns off.
    pub confirm_each_install: bool,
    /// The variant « Installer » takes when none was chosen; an item without
    /// it asks which ([`install_choice`]). Whatever it is, the plan is shown.
    ///
    /// [`install_choice`]: crate::catalog::community::variant::install_choice
    pub preferred_variant: VariantKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdatesConfig {
    pub mode: UpdateMode,
    /// When the scheduled run happens: read strictly into
    /// these types, a value they cannot hold is the key's default.
    pub frequency: Frequency,
    pub weekday: Weekday,
    pub month_day: MonthDay,
    pub time: Hm,
    pub notify: bool,
    pub include_apps: bool,
    pub on_metered: bool,
}

impl UpdatesConfig {
    /// The four schedule keys together.
    pub fn schedule(&self) -> Schedule {
        Schedule {
            frequency: self.frequency,
            weekday: self.weekday,
            month_day: self.month_day,
            time: self.time,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ImagesConfig {
    pub remote: RemoteImages,
}

/// `updates.mode`: what the scheduled run does. `off` runs nothing in the
/// background (the store still looks when it opens); `notify` looks and
/// tells; `install-apps` also installs the updates of the apps the person
/// installed for themselves with Flatpak, never anything of the system's.
/// `install-all` is reserved and not a value of this build: it reads as a
/// bad value, so the default (`notify`), never more.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum UpdateMode {
    Off,
    Notify,
    InstallApps,
}

/// `images.remote`: whether pictures may come from the internet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RemoteImages {
    Ask,
    On,
    Off,
}

fn order_as_ids<S: Serializer>(order: &SourceOrder, out: S) -> Result<S::Ok, S::Error> {
    order.as_slice().serialize(out)
}

impl Default for StoreConfig {
    /// What the store applies for a key nobody set (the table of
    /// `docs/architecture.md` section 6, and the `default` of Settings'
    /// controls).
    fn default() -> Self {
        let on = Toggle { enabled: true };
        let off = Toggle { enabled: false };
        Self {
            sources: SourcesConfig {
                order: SourceOrder::default(),
                pacman: on,
                flatpak: FlatpakConfig {
                    enabled: true,
                    scope: FlatpakInstallation::System,
                },
                appimage: on,
                snap: off,
                aur: AurConfig {
                    enabled: false,
                    browse: false,
                    show_build_script: false,
                    confirm_each_install: true,
                    preferred_variant: VariantKind::Binary,
                },
                apt: off,
            },
            updates: UpdatesConfig {
                mode: UpdateMode::Notify,
                frequency: Schedule::DEFAULT.frequency,
                weekday: Schedule::DEFAULT.weekday,
                month_day: Schedule::DEFAULT.month_day,
                time: Schedule::DEFAULT.time,
                notify: true,
                include_apps: true,
                on_metered: false,
            },
            images: ImagesConfig {
                remote: RemoteImages::Ask,
            },
        }
    }
}

impl SourcesConfig {
    /// Whether `source` is switched on.
    pub fn enabled(&self, source: SourceId) -> bool {
        match source {
            SourceId::Pacman => self.pacman.enabled,
            SourceId::Flatpak => self.flatpak.enabled,
            SourceId::AppImage => self.appimage.enabled,
            SourceId::Snap => self.snap.enabled,
            SourceId::Aur => self.aur.enabled,
            SourceId::Apt => self.apt.enabled,
        }
    }
}

/// Where the administrator's locks stand.
#[derive(Debug, Clone, PartialEq)]
pub enum LockState {
    /// No lock file exists: nothing is locked.
    Free,
    /// `source` was read; `keys` are the keys it locks.
    Applied {
        source: std::path::PathBuf,
        keys: BTreeSet<String>,
    },
    /// A lock file exists and cannot be used: every key is locked to its
    /// default. The error names the file and the reason.
    Unusable(hyprnux_policy::Error),
}

/// The key of [`AurConfig::browse`], whose lock decides [`EffectiveConfig::aur_shown`].
const BROWSE_KEY: &str = "sources.aur.browse";

/// Why `store.json` as a whole was not used (its keys are then the
/// defaults).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserFileProblem {
    /// It exists but could not be read (not a regular file, no permission).
    Unreadable(io::ErrorKind),
    TooLarge,
    NotJson,
    NotAnObject,
}

/// What was wrong in what the person (or an administrator) wrote, kept for
/// Advanced. Never an error: the store carries on with defaults.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Problems {
    pub user_file: Option<UserFileProblem>,
    /// Keys whose value is not one the key takes, in table order: each
    /// uses its default. A locked key can be here too, when the lock file
    /// holds a value the store does not know.
    pub bad_values: Vec<&'static str>,
}

/// The settings the store acts on: `store.json` with the locks applied.
#[derive(Debug, Clone, PartialEq)]
pub struct EffectiveConfig {
    pub config: StoreConfig,
    pub locks: LockState,
    pub problems: Problems,
}

impl EffectiveConfig {
    /// Whether the AUR's apps are shown: the one value every reader of the
    /// AUR's archive and of its apps asks (the window's search, the archive's
    /// fetch and its consent, the community versions, the community updates).
    ///
    /// `browse`, or `enabled`: turning the AUR on shows it. The exception is
    /// an administrator who locked `browse` off: the AUR then stays hidden
    /// even with `enabled` on. A lock file that cannot be used locks every
    /// key to its default, which shows nothing, so it keeps `browse` alone.
    /// A locked `enabled` that is off leaves `browse` as it was. Installing
    /// never reads this: it depends on `enabled` alone.
    pub fn aur_shown(&self) -> bool {
        let aur = &self.config.sources.aur;
        if aur.browse {
            return true;
        }
        aur.enabled
            && !matches!(self.locks, LockState::Unusable(_))
            && self.locked_by(BROWSE_KEY).is_none()
    }

    /// The lock file that fixes `key` (one of [`KEYS`]), for "Set by your
    /// administrator". When the lock file is unusable it is that file, for
    /// every key.
    pub fn locked_by(&self, key: &str) -> Option<&Path> {
        debug_assert!(schema::known_key(key).is_some(), "{key} is not lockable");
        match &self.locks {
            LockState::Free => None,
            LockState::Applied { source, keys } => keys.contains(key).then_some(source.as_path()),
            LockState::Unusable(error) => Some(error.path()),
        }
    }
}
