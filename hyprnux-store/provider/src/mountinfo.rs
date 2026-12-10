//! Where the sandbox put the folder it was granted.
//!
//! Settings binds each folder of the page's `access` into the sandbox at its
//! own absolute path, and gives the provider no `HOME`, no passwd and no
//! list of folders (`XDG_RUNTIME_DIR` and a few fixed variables are all it
//! has). The one thing it can read is `/proc/self/mountinfo`, whose fifth
//! field is the mount point of each mount of its own namespace: the granted
//! folder is the one that ends with `.local/state/org.hyprnux.store/activation`.
//! Nothing else the sandbox mounts (`/usr`, `/dev`, `/proc`, the cache)
//! looks like it.
//!
//! Exactly one such mount is the folder. None: the folder was not there
//! when the batch started (Settings binds only a folder that exists), the
//! service has not run yet. More than one different path: no guess.
//! `watch` never needs the path: it is written `~/…`.

use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Component, Path, PathBuf};

/// The folder's last four parts: the Store's folder under `~/.local/state`
/// and the service's folder in it.
pub const TAIL: [&str; 4] = [".local", "state", "org.hyprnux.store", "activation"];

/// The biggest `mountinfo` read: a sandbox lists a dozen mounts.
pub const MAX_BYTES: u64 = 1 << 20;

/// What the mounts said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Found {
    None,
    One(PathBuf),
    Many,
}

/// The granted folder in the text of `mountinfo`.
pub fn find(text: &[u8]) -> Found {
    let mut found: Vec<PathBuf> = Vec::new();
    for line in text.split(|byte| *byte == b'\n') {
        // `id parent major:minor root mount-point options … - type source …`
        let Some(field) = line.split(|byte| *byte == b' ').nth(4) else {
            continue;
        };
        let path = PathBuf::from(OsString::from_vec(unescape(field)));
        let Some(path) = folder(&path) else {
            continue;
        };
        if !found.contains(&path) {
            found.push(path);
        }
    }
    match found.len() {
        0 => Found::None,
        1 => Found::One(found.remove(0)),
        _ => Found::Many,
    }
}

/// `path` in its normal form when it is an absolute path of plain parts
/// that ends with [`TAIL`].
fn folder(path: &Path) -> Option<PathBuf> {
    if !path.is_absolute() {
        return None;
    }
    let mut parts: Vec<&OsStr> = Vec::new();
    for component in path.components() {
        match component {
            Component::RootDir => {}
            Component::Normal(part) => parts.push(part),
            // `..`, never in a mount point the kernel writes (a `.` inside a
            // path is dropped by `components`, which is the normal form).
            _ => return None,
        }
    }
    let start = parts.len().checked_sub(TAIL.len())?;
    let ends_so = parts[start..]
        .iter()
        .zip(TAIL)
        .all(|(part, tail)| part.as_bytes() == tail.as_bytes());
    if !ends_so {
        return None;
    }
    let mut normal = PathBuf::from("/");
    normal.extend(parts);
    Some(normal)
}

/// The kernel's escapes in a field: a backslash and three octal digits
/// stand for the byte (` ` is `\040`, a tab `\011`, a new line `\012`, a
/// backslash `\134`). A backslash that starts no such escape stays as it is.
fn unescape(field: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(field.len());
    let mut at = 0;
    while at < field.len() {
        let octal = field.get(at + 1..at + 4).filter(|digits| {
            field[at] == b'\\' && digits.iter().all(|d| (b'0'..=b'7').contains(d))
        });
        match octal {
            Some(digits) => {
                let value = digits
                    .iter()
                    .fold(0u32, |sum, digit| sum * 8 + u32::from(digit - b'0'));
                // Three octal digits reach 0o777: only a byte is an escape.
                match u8::try_from(value) {
                    Ok(byte) => {
                        out.push(byte);
                        at += 4;
                    }
                    Err(_) => {
                        out.push(field[at]);
                        at += 1;
                    }
                }
            }
            None => {
                out.push(field[at]);
                at += 1;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests;
