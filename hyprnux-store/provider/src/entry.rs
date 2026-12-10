//! The activation entries, as far as this program needs them: which ids
//! exist, and whether the one a call names is one.
//!
//! An entry is a file `<id>.json` in the system's entries folder (see
//! `docs/headless-install.md`, "Activation entries"). The service, outside
//! the sandbox, reads and validates the whole file and is the barrier that
//! counts. This program reads only enough to not offer a request the service
//! would refuse at once: the file exists under the checked folder
//! ([`crate::places::Places::entries_dir`]), is a regular file of the
//! system's of at most 4 KiB (no link, not the person's, not writable by
//! the group or others), and is a JSON object whose `v` is 1 and whose `id` is
//! its own name. It never reads which package, unit or file an entry names,
//! and nothing here names an entry or a package.
//!
//! The grammar of an id, the size and the format number are the service's
//! (`src/activation/entries.rs` of the Store), copied here on purpose: this
//! program does not depend on the Store's crate, and a test reads the
//! Store's source to keep the copies equal.

use std::fs::File;
use std::io::Read;
use std::os::fd::OwnedFd;
use std::str::FromStr;

use rustix::fs::{Dir, FileType, Mode};
use serde_json::Value;

use crate::places::{Owner, Places, FILE_FLAGS};
use crate::refusal::Refusal;

/// The entry format (the `v` field).
pub const FORMAT: u64 = 1;
/// The longest id.
pub const ID_MAX: usize = 32;
/// The biggest entry file.
pub const ENTRY_BYTES_MAX: u64 = 4096;
/// The most names read in the folder: more is a folder nobody made on
/// purpose, and nothing in it is listed.
pub const ENTRIES_MAX: usize = 64;

/// The short word an entry goes by: the name of its file without `.json`.
/// `[a-z][a-z0-9-]{0,31}`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EntryId(String);

impl EntryId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for EntryId {
    type Err = ();

    fn from_str(text: &str) -> Result<Self, ()> {
        let bytes = text.as_bytes();
        if bytes.is_empty() || bytes.len() > ID_MAX || !bytes[0].is_ascii_lowercase() {
            return Err(());
        }
        let plain = |b: &u8| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-';
        if !bytes.iter().all(plain) {
            return Err(());
        }
        Ok(Self(text.to_string()))
    }
}

/// Whether the entry `id` is there and as it must be.
pub fn check(places: &Places, id: &EntryId) -> Result<(), Refusal> {
    let dir = places.entries_dir()?;
    check_file(
        &dir,
        &format!("{}.json", id.as_str()),
        id.as_str(),
        places.owner(),
    )
}

/// The ids of the entries that are there and as they must be, sorted, at
/// most [`crate::state::LISTED_MAX`] (a snapshot holds 256 keys, and each
/// entry takes six). A folder that cannot be used lists nothing.
pub fn list(places: &Places) -> Vec<EntryId> {
    let Ok(dir) = places.entries_dir() else {
        return Vec::new();
    };
    let Ok(mut listing) = Dir::read_from(&dir) else {
        return Vec::new();
    };
    let mut names: Vec<Vec<u8>> = Vec::new();
    while let Some(item) = listing.read() {
        let Ok(item) = item else {
            return Vec::new();
        };
        let name = item.file_name().to_bytes();
        if name == b"." || name == b".." {
            continue;
        }
        if names.len() == ENTRIES_MAX {
            return Vec::new();
        }
        names.push(name.to_vec());
    }
    names.sort();
    let mut ids = Vec::new();
    for name in names {
        let Ok(name) = String::from_utf8(name) else {
            continue;
        };
        let Some(stem) = name.strip_suffix(".json") else {
            continue;
        };
        let Ok(id) = stem.parse::<EntryId>() else {
            continue;
        };
        if check_file(&dir, &name, stem, places.owner()).is_ok() {
            ids.push(id);
        }
    }
    ids.truncate(crate::state::LISTED_MAX);
    ids
}

/// The file `name` of `dir`, opened and checked, and read as far as an
/// entry's first two fields.
fn check_file(dir: &OwnedFd, name: &str, stem: &str, owner: Owner) -> Result<(), Refusal> {
    let fd = rustix::fs::openat(dir, name, FILE_FLAGS, Mode::empty()).map_err(Refusal::of_open)?;
    let stat = rustix::fs::fstat(&fd).map_err(Refusal::io)?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
        return Err(Refusal::NotRegular);
    }
    if stat.st_mode & 0o022 != 0 {
        return Err(Refusal::Writable);
    }
    if !owner.accepts(stat.st_uid, false) {
        return Err(Refusal::Owner);
    }
    if u64::try_from(stat.st_size).unwrap_or(u64::MAX) > ENTRY_BYTES_MAX {
        return Err(Refusal::TooLarge);
    }
    // The file may grow after the check: the cap holds anyway.
    let mut bytes = Vec::new();
    File::from(fd)
        .take(ENTRY_BYTES_MAX + 1)
        .read_to_end(&mut bytes)
        .map_err(|why| Refusal::of_std(&why))?;
    if bytes.len() as u64 > ENTRY_BYTES_MAX {
        return Err(Refusal::TooLarge);
    }
    let value: Value = serde_json::from_slice(&bytes).map_err(|_| Refusal::Content)?;
    let format = value.get("v").and_then(Value::as_u64);
    let own_id = value.get("id").and_then(Value::as_str);
    if format == Some(FORMAT) && own_id == Some(stem) {
        Ok(())
    } else {
        Err(Refusal::Content)
    }
}

#[cfg(test)]
mod tests;
