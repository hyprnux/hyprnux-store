//! The keys an administrator may lock: one compiled table, shared by the lock
//! reader and the typed config. Tests hold it to the keys Settings' pages for
//! the store define and to the shared policy vectors.

use hyprnux_policy::{LeafType, Schema};

/// Every lockable key of `store.json` (dotted, from its root) with the type
/// its value has. A number control locks as `Number`, never `Integer`.
pub const KEYS: [(&str, LeafType); 21] = [
    ("images.remote", LeafType::String),
    ("sources.appimage.enabled", LeafType::Bool),
    ("sources.apt.enabled", LeafType::Bool),
    ("sources.aur.browse", LeafType::Bool),
    ("sources.aur.confirmEachInstall", LeafType::Bool),
    ("sources.aur.enabled", LeafType::Bool),
    ("sources.aur.preferredVariant", LeafType::String),
    ("sources.aur.showBuildScript", LeafType::Bool),
    ("sources.flatpak.enabled", LeafType::Bool),
    ("sources.flatpak.scope", LeafType::String),
    ("sources.order", LeafType::StringArray),
    ("sources.pacman.enabled", LeafType::Bool),
    ("sources.snap.enabled", LeafType::Bool),
    ("updates.frequency", LeafType::String),
    ("updates.includeApps", LeafType::Bool),
    ("updates.mode", LeafType::String),
    ("updates.monthDay", LeafType::Number),
    ("updates.notify", LeafType::Bool),
    ("updates.onMetered", LeafType::Bool),
    ("updates.time", LeafType::String),
    ("updates.weekday", LeafType::String),
];

/// The schema `hyprnux_policy::read_locks` checks a lock file against.
pub fn lock_schema() -> Schema {
    // A fixed table: a test builds it, so this cannot fail in a shipped build.
    Schema::new(KEYS).expect("the compiled lock schema is valid")
}

/// The table's own spelling of `key`, if it is a lockable key.
pub fn known_key(key: &str) -> Option<&'static str> {
    KEYS.iter()
        .find(|(name, _)| *name == key)
        .map(|(name, _)| *name)
}

#[cfg(test)]
mod tests;
