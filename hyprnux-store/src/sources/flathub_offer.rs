//! The person's answer to the Flathub card: `flathub-offer.json` in the
//! state folder, written once they answered (added, or not), so the card
//! is not shown again.
//!
//! ```json
//! { "version": 1, "answer": "added", "at": 1790000000 }
//! ```
//!
//! **Reading** never fails: a file that is missing, not a regular file, a
//! link, not ours or open to others, larger than [`MAX_FILE`], of another
//! version or with an unknown field reads as no answer, and the card shows.
//! **Writing** is atomic, in the held folder, one at a time; a closed card
//! (Escape, the window closed, a crash) writes nothing.

use std::fs::File;
use std::io::{self, Write as _};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::private_dir::PrivateDirError;
use crate::sources::updates::file::{read_bounded, write_named};
use crate::state_dir::{StateDir, StateDirError, StateFolder};

/// The file's name in the state folder.
pub const NAME: &str = "flathub-offer.json";
/// The version written and read.
pub const VERSION: u32 = 1;
/// The file's size at most, checked before it is written and when read.
pub const MAX_FILE: usize = 4 * 1024;

/// One write at a time: two answers that end close together each replace
/// the file, and share the temporary file's name.
static WRITING: Mutex<()> = Mutex::new(());

/// What the person answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Answer {
    /// Flathub was added, and read back as Flathub.
    Added,
    /// A source was added, but it does not read back as Flathub.
    AddedUnverified,
    /// « Pas maintenant »: nothing added.
    Declined,
}

/// The answer, and when it was given (seconds since the epoch).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OfferRecord {
    pub answer: Answer,
    pub at: u64,
}

/// The file as it is on disk: exactly these fields, no others.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct OnDisk {
    version: u32,
    answer: Answer,
    at: u64,
}

/// Why the answer was not written; the file is as it was.
#[derive(Debug, thiserror::Error)]
pub enum OfferWriteError {
    #[error("the state folder cannot be used: {0}")]
    State(#[from] StateDirError),
    #[error("the answer cannot be encoded: {0}")]
    Encode(#[from] serde_json::Error),
    #[error("the answer is larger than {MAX_FILE} bytes")]
    TooLarge,
    #[error("{0}")]
    Folder(#[from] PrivateDirError),
}

/// The answer in the file of `state`; `None` for any deviation (module
/// docs), and for the refusing seam.
pub fn read(state: &StateDir) -> Option<OfferRecord> {
    match state.open() {
        Ok(Some(folder)) => read_in(&folder),
        Ok(None) | Err(_) => None,
    }
}

fn read_in(folder: &StateFolder) -> Option<OfferRecord> {
    let bytes = read_bounded(folder.fd(), folder.uid(), NAME, MAX_FILE)?;
    let file: OnDisk = serde_json::from_slice(&bytes).ok()?;
    (file.version == VERSION).then_some(OfferRecord {
        answer: file.answer,
        at: file.at,
    })
}

/// Writes `record` as the file of `state`. Nothing is written for the
/// refusing seam. Blocks: run it off the UI thread.
pub fn write(state: &StateDir, record: &OfferRecord) -> Result<(), OfferWriteError> {
    let _one = WRITING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(folder) = state.open()? else {
        return Ok(());
    };
    write_in(&folder, record, |out, bytes| out.write_all(bytes))
}

/// `record` as the file of `folder`, atomically, through `fill` (a test
/// makes it fail).
fn write_in(
    folder: &StateFolder,
    record: &OfferRecord,
    fill: impl FnOnce(&mut File, &[u8]) -> io::Result<()>,
) -> Result<(), OfferWriteError> {
    let mut bytes = serde_json::to_vec(&OnDisk {
        version: VERSION,
        answer: record.answer,
        at: record.at,
    })?;
    bytes.push(b'\n');
    if bytes.len() > MAX_FILE {
        return Err(OfferWriteError::TooLarge);
    }
    write_named(folder, NAME, &bytes, fill)?;
    Ok(())
}

#[cfg(test)]
mod tests;
