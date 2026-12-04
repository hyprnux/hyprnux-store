//! Reading `store.json` and the lock file, and putting them together.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use hyprnux_policy::{read_locks, Trust};
use rustix::fs::{open, Mode, OFlags};
use serde::de::DeserializeOwned;
use serde_json::Value;

use super::schema::{known_key, lock_schema, KEYS};
use super::{
    AurConfig, EffectiveConfig, FlatpakConfig, ImagesConfig, LockState, Problems, SourcesConfig,
    StoreConfig, Toggle, UpdatesConfig, UserFileProblem,
};
use crate::backend::SystemRoot;
use crate::catalog::prefer::SourceOrder;
use crate::ident::SourceId;

/// The most of `store.json` that is read. Settings writes a few hundred
/// bytes.
const USER_FILE_MAX: u64 = 256 * 1024;

/// Where the settings come from: the person's file and the administrator's
/// lock files, with the trust the lock files are held to.
#[derive(Debug, Clone)]
pub struct ConfigSource {
    /// `None` when there is no home folder to read it from: the locks still
    /// apply, over the defaults.
    user_file: Option<PathBuf>,
    lock_files: [PathBuf; 2],
    trust: Trust,
}

impl ConfigSource {
    /// The lock files under `root` and the person's `hyprnux/store.json`
    /// in the configuration folder `config_home` (`$XDG_CONFIG_HOME` when
    /// absolute, else `$HOME/.config`: `i18n::language::user_config_home`,
    /// the rule by which Settings puts its pages' `~/.config/hyprnux/store.json`);
    /// with no configuration folder, the locks alone. Held to the system's
    /// trust, as [`of`](Self::of).
    pub fn for_config_home(root: &SystemRoot, config_home: Option<&Path>) -> Self {
        Self {
            user_file: config_home.map(user_file_in),
            ..Self::of(root, PathBuf::new())
        }
    }

    /// The lock files under `root`, held to the system's trust (root-owned,
    /// below `/etc` or `/usr/lib`). A sandbox root cannot meet it, so its lock
    /// files, if any, read as unusable: the store fails closed rather than
    /// trust a lock file it cannot vouch for.
    pub fn of(root: &SystemRoot, user_file: PathBuf) -> Self {
        Self {
            user_file: Some(user_file),
            lock_files: root.store_lock_files(),
            trust: Trust::system(),
        }
    }

    /// Tests: the lock files of the sandbox `root`, trusted when owned by
    /// whoever owns `root`.
    #[cfg(test)]
    pub fn sandboxed(root: &SystemRoot, user_file: PathBuf, owner_uid: u32) -> Self {
        Self {
            user_file: Some(user_file),
            lock_files: root.store_lock_files(),
            trust: Trust::for_tests(owner_uid, root.base()),
        }
    }

    /// The files a change of which changes the config.
    pub fn watched(&self) -> Vec<PathBuf> {
        let mut files: Vec<PathBuf> = self.user_file.iter().cloned().collect();
        files.extend(self.lock_files.iter().cloned());
        files
    }

    /// Reads everything now: `store.json`, then the locks over it.
    pub fn load(&self) -> EffectiveConfig {
        let mut problems = Problems::default();
        let user = match &self.user_file {
            Some(path) => read_user_file(path),
            None => Ok(BTreeMap::new()),
        };
        let mut values = match user {
            Ok(values) => values,
            Err(problem) => {
                problems.user_file = Some(problem);
                BTreeMap::new()
            }
        };
        let locks = match read_locks(&self.lock_files, &lock_schema(), &self.trust) {
            Ok(None) => LockState::Free,
            Ok(Some(locks)) => {
                let mut keys = std::collections::BTreeSet::new();
                for (key, value) in locks.values {
                    // The schema vouches for every key.
                    if let Some(key) = known_key(&key) {
                        values.insert(key, value);
                        keys.insert(key.to_owned());
                    }
                }
                LockState::Applied {
                    source: locks.source,
                    keys,
                }
            }
            Err(error) => {
                // Fail closed: nothing the person wrote counts.
                values.clear();
                LockState::Unusable(error)
            }
        };
        let (config, bad_values) = StoreConfig::from_values(&values);
        problems.bad_values = bad_values;
        EffectiveConfig {
            config,
            locks,
            problems,
        }
    }
}

/// The person's `store.json` in the configuration folder `config_home`.
fn user_file_in(config_home: &Path) -> PathBuf {
    config_home.join("hyprnux/store.json")
}

/// The value at the dotted `key` of a nested JSON object, if every step is an
/// object.
fn lookup<'a>(root: &'a Value, key: &str) -> Option<&'a Value> {
    key.split('.').try_fold(root, |node, part| node.get(part))
}

/// The lockable keys `store.json` holds. A missing file holds none; the rest
/// of the file (unknown keys) is ignored.
fn read_user_file(path: &Path) -> Result<BTreeMap<&'static str, Value>, UserFileProblem> {
    let text = match read_bounded(path) {
        Ok(Some(text)) => text,
        Ok(None) => return Ok(BTreeMap::new()),
        Err(problem) => return Err(problem),
    };
    let root: Value = serde_json::from_slice(&text).map_err(|_| UserFileProblem::NotJson)?;
    if !root.is_object() {
        return Err(UserFileProblem::NotAnObject);
    }
    Ok(KEYS
        .iter()
        .filter_map(|(key, _)| lookup(&root, key).map(|value| (*key, value.clone())))
        .collect())
}

/// The file's bytes; `None` when it does not exist. Opened without blocking
/// and checked on the open descriptor, so a FIFO is refused, never waited on.
fn read_bounded(path: &Path) -> Result<Option<Vec<u8>>, UserFileProblem> {
    let fd = match open(
        path,
        OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    ) {
        Ok(fd) => fd,
        Err(errno) if io::Error::from(errno).kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(errno) => return Err(UserFileProblem::Unreadable(io::Error::from(errno).kind())),
    };
    let file = File::from(fd);
    let meta = file
        .metadata()
        .map_err(|error| UserFileProblem::Unreadable(error.kind()))?;
    if !meta.is_file() {
        return Err(UserFileProblem::Unreadable(io::ErrorKind::InvalidInput));
    }
    let mut bytes = Vec::new();
    file.take(USER_FILE_MAX + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| UserFileProblem::Unreadable(error.kind()))?;
    if bytes.len() as u64 > USER_FILE_MAX {
        return Err(UserFileProblem::TooLarge);
    }
    Ok(Some(bytes))
}

/// Reads one key after another from the effective values, remembering the
/// keys whose value is not one it takes.
struct Reader<'a> {
    values: &'a BTreeMap<&'static str, Value>,
    bad: Vec<&'static str>,
}

impl Reader<'_> {
    /// The value of `key`, or `default` when it is missing or of another
    /// shape (counted when present).
    fn get<T: DeserializeOwned>(&mut self, key: &'static str, default: T) -> T {
        debug_assert!(known_key(key).is_some(), "{key} is not in the key table");
        match self.values.get(key) {
            None => default,
            Some(value) => serde_json::from_value(value.clone()).unwrap_or_else(|_| {
                self.bad.push(key);
                default
            }),
        }
    }

    /// `sources.order`: read one entry at a time, an id this build does not
    /// know or a non-string skipped (a newer store may know more), then
    /// [`SourceOrder::new`]'s rules (a repeat keeps its first place, the
    /// missing sources follow).
    fn order(&mut self, key: &'static str, default: SourceOrder) -> SourceOrder {
        match self.values.get(key) {
            None => default,
            Some(Value::Array(entries)) => {
                SourceOrder::new(
                    entries
                        .iter()
                        .filter_map(|entry| entry.as_str()?.parse::<SourceId>().ok()),
                )
                .0
            }
            Some(_) => {
                self.bad.push(key);
                default
            }
        }
    }
}

impl StoreConfig {
    /// The config the effective `values` say, and the keys whose value was
    /// not usable (in table order). A key missing from `values` is the
    /// default.
    fn from_values(values: &BTreeMap<&'static str, Value>) -> (Self, Vec<&'static str>) {
        let d = Self::default();
        let mut r = Reader {
            values,
            bad: Vec::new(),
        };
        let config = Self {
            sources: SourcesConfig {
                order: r.order("sources.order", d.sources.order),
                pacman: Toggle {
                    enabled: r.get("sources.pacman.enabled", d.sources.pacman.enabled),
                },
                flatpak: FlatpakConfig {
                    enabled: r.get("sources.flatpak.enabled", d.sources.flatpak.enabled),
                    scope: r.get("sources.flatpak.scope", d.sources.flatpak.scope),
                },
                appimage: Toggle {
                    enabled: r.get("sources.appimage.enabled", d.sources.appimage.enabled),
                },
                snap: Toggle {
                    enabled: r.get("sources.snap.enabled", d.sources.snap.enabled),
                },
                aur: AurConfig {
                    enabled: r.get("sources.aur.enabled", d.sources.aur.enabled),
                    browse: r.get("sources.aur.browse", d.sources.aur.browse),
                    show_build_script: r.get(
                        "sources.aur.showBuildScript",
                        d.sources.aur.show_build_script,
                    ),
                    confirm_each_install: r.get(
                        "sources.aur.confirmEachInstall",
                        d.sources.aur.confirm_each_install,
                    ),
                    preferred_variant: r.get(
                        "sources.aur.preferredVariant",
                        d.sources.aur.preferred_variant,
                    ),
                },
                apt: Toggle {
                    enabled: r.get("sources.apt.enabled", d.sources.apt.enabled),
                },
            },
            updates: UpdatesConfig {
                mode: r.get("updates.mode", d.updates.mode),
                frequency: r.get("updates.frequency", d.updates.frequency),
                weekday: r.get("updates.weekday", d.updates.weekday),
                month_day: r.get("updates.monthDay", d.updates.month_day),
                time: r.get("updates.time", d.updates.time),
                notify: r.get("updates.notify", d.updates.notify),
                include_apps: r.get("updates.includeApps", d.updates.include_apps),
                on_metered: r.get("updates.onMetered", d.updates.on_metered),
            },
            images: ImagesConfig {
                remote: r.get("images.remote", d.images.remote),
            },
        };
        let mut bad = r.bad;
        bad.sort_by_key(|key| KEYS.iter().position(|(name, _)| name == key));
        (config, bad)
    }
}
