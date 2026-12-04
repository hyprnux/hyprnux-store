//! The disclosure level the person chose in Settings
//! (`docs/ux-disclosure.md`): the `showAdvanced` key of
//! `$XDG_CONFIG_HOME/hyprnux-settings/preferences.json`, the one switch
//! Settings and the store share. Settings owns the file; the store reads
//! that key only, never writes the file and keeps no copy of it.
//!
//! **Followed by inotify, never by a timer.** Settings saves the file by
//! writing a temporary file and renaming it over the name. A [`NameWatch`]
//! on the name (it sits on the deepest folder that exists, so neither
//! `hyprnux-settings/` nor the file need exist yet) wakes for that rename
//! and for an edit in place, and the file is read again. The watch is armed
//! before the first read, so a save during it is not missed. Each read is
//! sent, changed or not: the window ignores a level it already has.
//!
//! **Basic unless the file says Advanced.** No config folder the store may
//! read ([`Scope`](crate::i18n::language::Scope): root reads none, nor a folder
//! another user may write to), a missing file, one that is not a regular
//! file (a FIFO is refused, never waited on), one over [`MAX_BYTES`], not
//! a JSON object, or whose `showAdvanced` is missing, repeated or not a
//! boolean: Basic. The values of the file's other keys are skipped unbuilt.
//!
//! **`--qa-level` is the run's level, alone.** A debug run given one keeps
//! it: the file is neither read nor followed, so a bench never shows the
//! person's own choice, and never changes under it. A value the flag
//! cannot take stops the run before the window (`cli`), and release builds
//! refuse the flag: neither falls back to the file.

use std::fmt;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use rustix::fs::{open, Mode, OFlags};
use serde::de::{Error as _, IgnoredAny, MapAccess, Visitor};
use serde::{Deserialize, Deserializer};

use crate::catalog::watch::NameWatch;
use crate::ui::level::Level;

#[cfg(test)]
mod tests;

/// The most the file may weigh. Settings writes a few hundred bytes (the
/// switch and the adapters it remembers); anything larger is not its file.
pub const MAX_BYTES: u64 = 64 * 1024;

/// The file under the config folder `config_home`.
pub fn path_in(config_home: &Path) -> PathBuf {
    config_home
        .join("hyprnux-settings")
        .join("preferences.json")
}

/// The one key read.
const KEY: &str = "showAdvanced";

/// The file's `showAdvanced`: a JSON object only (a derived struct would
/// also take an array), every other key's value skipped without being
/// built, the key at most once and a boolean, `false` when absent.
struct ShowAdvanced(bool);

impl<'de> Deserialize<'de> for ShowAdvanced {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_map(PreferencesObject)
    }
}

struct PreferencesObject;

impl<'de> Visitor<'de> for PreferencesObject {
    type Value = ShowAdvanced;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Settings' preferences, a JSON object")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<ShowAdvanced, A::Error> {
        let mut show = None;
        while let Some(key) = map.next_key::<String>()? {
            if key != KEY {
                map.next_value::<IgnoredAny>()?;
            } else if show.replace(map.next_value::<bool>()?).is_some() {
                return Err(A::Error::duplicate_field(KEY));
            }
        }
        Ok(ShowAdvanced(show.unwrap_or(false)))
    }
}

/// The level `path` says: Advanced only when it is a regular file of at
/// most [`MAX_BYTES`] whose `showAdvanced` is `true`; anything else, Basic.
pub fn read(path: &Path) -> Level {
    let advanced = read_bounded(path)
        .and_then(|bytes| serde_json::from_slice::<ShowAdvanced>(&bytes).ok())
        .is_some_and(|ShowAdvanced(show)| show);
    if advanced {
        Level::Advanced
    } else {
        Level::Basic
    }
}

/// The file's bytes, or `None`: missing, unreadable, not a regular file
/// (checked on the open descriptor, opened without blocking) or too large.
fn read_bounded(path: &Path) -> Option<Vec<u8>> {
    let flags = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC;
    let file = File::from(open(path, flags, Mode::empty()).ok()?);
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= MAX_BYTES).then_some(bytes)
}

/// The run's level, and the watch that keeps it in step when it comes from
/// the file.
///
/// `qa`: `--qa-level`'s, which is the level as given: nothing is read or
/// followed, and `changed` is never called. Otherwise the file under
/// `config_home` (the folder the store may read; `None`: Basic, nothing
/// followed) is watched, then read, and `changed` gets each level read
/// after a change, from the watch's thread. A watch that cannot be made
/// leaves the level read now, said once on stderr. Dropping the watch ends
/// its thread.
pub fn start(
    qa: Option<Level>,
    config_home: Option<&Path>,
    mut changed: impl FnMut(Level) + Send + 'static,
) -> (Level, Option<NameWatch>) {
    if let Some(level) = qa {
        return (level, None);
    }
    let Some(config_home) = config_home else {
        return (Level::Basic, None);
    };
    let path = path_in(config_home);
    let reread = path.clone();
    let watch = NameWatch::spawn(path.clone(), "Settings' Advanced switch", move || {
        changed(read(&reread));
    });
    let level = read(&path);
    match watch {
        Ok(watch) => (level, Some(watch)),
        Err(why) => {
            eprintln!(
                "hyprnux-store: Settings' Advanced switch cannot be followed ({why}); \
                 the level read now is kept"
            );
            (level, None)
        }
    }
}
