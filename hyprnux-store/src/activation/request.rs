//! A page's request, `request.json`, and its cancellation, `cancel.json`:
//! the same closed grammar, one object, read as untrusted bytes.
//!
//! ```json
//! {"v":1,"op":"install","entry":"demo"}
//! ```
//!
//! - `v` is `1`, `op` is `install`, `plan` or `cancel`; nothing else is
//!   accepted, no other key, no other type.
//! - `entry` is the id of an entry the service loaded: required for
//!   `install` and `plan`; for `cancel` it may be left out (the run that is
//!   going on) and, when given, must be the entry that is running.
//!
//! The service never runs a name it did not load: the entries are the only
//! list, and no action word is written in code.

use serde::Deserialize;

use super::entries::{Entry, EntryId};
use super::folder::REQUEST_BYTES_MAX;

/// The request format (the `v` field).
pub const FORMAT: u64 = 1;

/// What a request asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Install,
    Plan,
    Cancel,
}

impl Op {
    pub fn word(self) -> &'static str {
        match self {
            Self::Install => "install",
            Self::Plan => "plan",
            Self::Cancel => "cancel",
        }
    }
}

/// A request that passed the grammar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub op: Op,
    /// Always set for `install` and `plan`; a `cancel` may leave it out.
    pub entry: Option<EntryId>,
}

/// Why a request is refused. Never says more than a word about the bytes:
/// they came from outside.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum RequestError {
    #[error("empty")]
    Empty,
    #[error("too large")]
    TooLarge,
    #[error("not a JSON object")]
    NotAnObject,
    #[error("not the request grammar (a key, a type or a format that is not expected)")]
    Grammar,
    #[error("a format other than 1")]
    Format,
    #[error("an operation that is not install, plan or cancel")]
    Operation,
    #[error("an entry that is missing")]
    EntryMissing,
    #[error("an entry that is not a loaded one")]
    EntryUnknown,
    #[error("a cancellation of an entry that is not running")]
    NotRunning,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Wire {
    v: u64,
    op: String,
    entry: Option<String>,
}

/// The request in `bytes`, against the entries `loaded` and the entry
/// `running` (the run going on, for a `cancel` that names one).
pub fn parse(
    bytes: &[u8],
    loaded: &[Entry],
    running: Option<&EntryId>,
) -> Result<Request, RequestError> {
    if bytes.is_empty() {
        return Err(RequestError::Empty);
    }
    if bytes.len() as u64 > REQUEST_BYTES_MAX {
        return Err(RequestError::TooLarge);
    }
    // An object, and only an object: JSON would also take a bare string, a
    // number or a list, and leading blanks.
    if bytes.first() != Some(&b'{') {
        return Err(RequestError::NotAnObject);
    }
    let wire: Wire = serde_json::from_slice(bytes).map_err(|_| RequestError::Grammar)?;
    if wire.v != FORMAT {
        return Err(RequestError::Format);
    }
    let op = match wire.op.as_str() {
        "install" => Op::Install,
        "plan" => Op::Plan,
        "cancel" => Op::Cancel,
        _ => return Err(RequestError::Operation),
    };
    let entry = match wire.entry {
        None => None,
        Some(text) => {
            let id: EntryId = text.parse().map_err(|_| RequestError::EntryUnknown)?;
            if !loaded.iter().any(|entry| entry.id == id) {
                return Err(RequestError::EntryUnknown);
            }
            Some(id)
        }
    };
    match (op, &entry) {
        (Op::Install | Op::Plan, None) => Err(RequestError::EntryMissing),
        (Op::Cancel, Some(id)) if running != Some(id) => Err(RequestError::NotRunning),
        _ => Ok(Request { op, entry }),
    }
}

#[cfg(test)]
mod tests;
