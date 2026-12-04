//! The Flathub file the store adds Flathub from: the `.flatpakrepo` its
//! package ships, [`FLATHUB_FILE`], outside Flatpak's own `remotes.d` (so
//! Flatpak never adds it to the system by itself). The store checks it
//! before Flatpak reads it, the same way Settings does
//! (`hyprnux-settings/src/flatpak/flathub_file.rs`), and refuses rather than
//! adds anything else:
//!
//! - the file and every folder above it, `/` included, are root's and
//!   writable by nobody else, never a link: walked by descriptor from `/`
//!   with the `rootfs` primitives, so no swap between the check and the
//!   read; a regular file of at most [`MAX_FILE_BYTES`];
//! - its text is one `[Flatpak Repo]` group of `Key=Value` lines, read the
//!   way GLib's key files are but stricter (a second group, a key twice, a
//!   line before the group, an unknown key or a carriage return are
//!   refused);
//! - `Url` is exactly [`FLATHUB_URL`] ([`is_flathub_url`]) and `GPGKey` a
//!   non-empty base64 key: the key that checks Flathub's signatures comes
//!   from this file, nothing is downloaded.
//!
//! Nothing here runs a program.

use std::collections::BTreeSet;
use std::ffi::CStr;
use std::path::{Path, PathBuf};

/// The file, on the real system.
pub const FLATHUB_FILE: &str = "/usr/share/hyprnux-store/flathub.flatpakrepo";
/// Its folders under `/`, walked one by one, and its name.
pub const FLATHUB_DIRS: [&CStr; 3] = [c"usr", c"share", c"hyprnux-store"];
pub const FLATHUB_NAME: &CStr = c"flathub.flatpakrepo";
/// The only address it may give.
pub const FLATHUB_URL: &str = "https://dl.flathub.org/repo/";
/// The name the store adds it under, in the person's installation.
pub const FLATHUB_REMOTE_NAME: &str = "flathub";
/// Its biggest size.
pub const MAX_FILE_BYTES: u64 = 16 * 1024;

/// The group a `.flatpakrepo` holds.
const GROUP: &str = "Flatpak Repo";
/// The keys it may hold (Flathub's own file has these and no other).
const KEYS: [&str; 7] = [
    "Title",
    "Url",
    "Homepage",
    "Comment",
    "Description",
    "Icon",
    "GPGKey",
];

/// Why the file's text is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ContentRefusal {
    #[error("the file is not UTF-8 text")]
    NotUtf8,
    /// A carriage return or another control character but the newlines.
    #[error("the file holds a control character other than a newline")]
    ControlCharacter,
    /// A key line before any group.
    #[error("a key line comes before the [Flatpak Repo] group")]
    OutsideGroup,
    /// `[Flatpak Repo]` a second time.
    #[error("the [Flatpak Repo] group is there twice")]
    DuplicateGroup,
    /// Another group, or a malformed header.
    #[error("the file holds another group, or a malformed group header")]
    OtherGroup,
    /// A line that is no `Key=Value`, comment or blank line.
    #[error("a line is no Key=Value, comment or blank line")]
    BadLine,
    /// A key twice.
    #[error("a key is there twice")]
    DuplicateKey,
    #[error("the file holds a key a Flathub file does not have")]
    UnknownKey,
    /// No `[Flatpak Repo]` group.
    #[error("the file has no [Flatpak Repo] group")]
    NoGroup,
    /// `Url` missing or not [`FLATHUB_URL`].
    #[error("Url is missing or is not Flathub's address")]
    OtherUrl,
    /// `GPGKey` missing, empty or not base64.
    #[error("GPGKey is missing, empty or not base64")]
    NoKey,
}

/// Why the file can't be used.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FileRefusal {
    /// It, or a folder above it, isn't there (the store isn't installed).
    #[error("the Flathub file is not there")]
    Missing,
    /// A folder or the file isn't root's, is writable by others, is a link,
    /// isn't a regular file, is too big or can't be read: the walk's reason.
    #[error("the Flathub file or a folder above it is not safe to read: {0}")]
    Unsafe(String),
    #[error("the Flathub file's text is refused: {0}")]
    Content(ContentRefusal),
}

/// Where the walk starts and whom everything must belong to: `/` and root
/// on the real system, a test root and this user in a test.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FileRoot {
    pub root: PathBuf,
    pub owner: u32,
}

impl FileRoot {
    pub fn system() -> Self {
        Self {
            root: PathBuf::from("/"),
            owner: 0,
        }
    }

    /// The file's path under this root.
    pub fn file(&self) -> PathBuf {
        let mut path = self.root.clone();
        for dir in FLATHUB_DIRS {
            path.push(dir.to_str().unwrap_or_default());
        }
        path.join(FLATHUB_NAME.to_str().unwrap_or_default())
    }
}

impl rootfs::Host for FileRoot {
    fn root(&self) -> &Path {
        &self.root
    }

    fn root_uid(&self) -> u32 {
        self.owner
    }

    /// Only the `RootDir` rule reads it, and the walk never uses that rule.
    fn root_gid(&self) -> u32 {
        self.owner
    }
}

/// Reads the file under `root` and checks it whole.
pub fn check(root: &FileRoot) -> Result<(), FileRefusal> {
    let unsafe_ = |error: rootfs::Error| FileRefusal::Unsafe(error.msg);
    let dir = rootfs::open_path(
        root,
        &FLATHUB_DIRS,
        rootfs::Rule::Trusted,
        rootfs::Rule::Trusted,
    )
    .map_err(unsafe_)?
    .ok_or(FileRefusal::Missing)?;
    let bytes = rootfs::read_file(root, dir.fd(), FLATHUB_NAME, None, MAX_FILE_BYTES)
        .map_err(unsafe_)?
        .ok_or(FileRefusal::Missing)?;
    check_contents(&bytes).map_err(FileRefusal::Content)
}

/// Checks the file's text: one strict `[Flatpak Repo]` group, Flathub's
/// address and a key.
pub fn check_contents(bytes: &[u8]) -> Result<(), ContentRefusal> {
    let text = std::str::from_utf8(bytes).map_err(|_| ContentRefusal::NotUtf8)?;
    if text.chars().any(|c| c.is_control() && c != '\n') {
        return Err(ContentRefusal::ControlCharacter);
    }
    let (mut in_group, mut seen_group) = (false, false);
    let mut keys = BTreeSet::new();
    let (mut url, mut key) = (None, None);
    for line in text.split('\n') {
        // GLib skips a line's leading whitespace and reads `#` lines as
        // comments.
        let line = line.trim_start_matches([' ', '\t']);
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(header) = line.strip_prefix('[') {
            if header.strip_suffix(']') != Some(GROUP) {
                return Err(ContentRefusal::OtherGroup);
            }
            if std::mem::replace(&mut seen_group, true) {
                return Err(ContentRefusal::DuplicateGroup);
            }
            in_group = true;
            continue;
        }
        if !in_group {
            return Err(ContentRefusal::OutsideGroup);
        }
        let Some((name, value)) = line.split_once('=') else {
            return Err(ContentRefusal::BadLine);
        };
        if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
            return Err(ContentRefusal::BadLine);
        }
        if !KEYS.contains(&name) {
            return Err(ContentRefusal::UnknownKey);
        }
        if !keys.insert(name) {
            return Err(ContentRefusal::DuplicateKey);
        }
        match name {
            "Url" => url = Some(value),
            "GPGKey" => key = Some(value),
            _ => {}
        }
    }
    if !seen_group {
        return Err(ContentRefusal::NoGroup);
    }
    // The file must give Flathub's address to the letter: `--from` hands it
    // to Flatpak as it is, and nothing is downloaded to complete it.
    if url != Some(FLATHUB_URL) {
        return Err(ContentRefusal::OtherUrl);
    }
    let base64 = |value: &str| {
        let body = value.trim_end_matches('=');
        !body.is_empty()
            && value.len() - body.len() <= 2
            && body
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/')
    };
    if !key.is_some_and(base64) {
        return Err(ContentRefusal::NoKey);
    }
    Ok(())
}

/// Whether `url` is Flathub's address: exactly [`FLATHUB_URL`], or it
/// without its final `/`. Anything else (another scheme, host, port, path,
/// case or a space) is not: a remote of another address is not Flathub.
pub fn is_flathub_url(url: &str) -> bool {
    url == FLATHUB_URL || Some(url) == FLATHUB_URL.strip_suffix('/')
}

#[cfg(test)]
mod tests;
