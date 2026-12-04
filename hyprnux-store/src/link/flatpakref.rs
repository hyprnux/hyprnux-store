//! A `.flatpakref` a link names, read only to find which app page to open.
//!
//! - **Opened safely.** `O_NOFOLLOW|O_NONBLOCK|O_CLOEXEC`, then `fstat` must
//!   say a regular file: a link, a fifo or a device is refused, never waited
//!   on. At most [`MAX_BYTES`] are read (through `take`, whatever the size
//!   says), and the text must be UTF-8.
//! - **Two keys.** Only `Name` and `Url` of the `[Flatpak Ref]` group are
//!   read; `GPGKey`, `RuntimeRepo`, `IsRuntime` and every other key or group
//!   are ignored. A key or that group given twice, or a line that is neither
//!   a group, a key nor a comment, refuses the file.
//! - **Flathub only.** `Url` must be [`FLATHUB_REPO`] once parsed by the
//!   store's URL grammar (`url.rs`): https, that exact host, the default
//!   port, that path, no user name, no query. Never a text prefix.
//!
//! The answer is an [`AppId`], whose page the app opens. Nothing here adds a
//! remote, installs or fetches anything. The store has no Flathub setting
//! yet, so the URL is this fixed one.

use std::fs::File;
use std::io::Read;

use rustix::fs::{Mode, OFlags};
use rustix::io::Errno;

use super::FlatpakRefPath;
use crate::ident::AppId;
use crate::url::Url;

/// The most bytes read from a `.flatpakref`.
pub const MAX_BYTES: u64 = 64 * 1024;
/// The Flathub repository a `.flatpakref` must name.
pub const FLATHUB_REPO: &str = "https://dl.flathub.org/repo/";
/// The group the two keys are read from.
const GROUP: &str = "Flatpak Ref";

/// Why a `.flatpakref` opens no page. Fixed words only: nothing from the
/// file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    #[error("the file could not be opened or read")]
    Unreadable,
    #[error("a symbolic link")]
    Link,
    #[error("not a regular file")]
    NotRegular,
    #[error("larger than 64 KiB")]
    TooLarge,
    #[error("not UTF-8 text")]
    NotText,
    #[error("not a key file, or a key given twice")]
    Malformed,
    #[error("no valid Name in [Flatpak Ref]")]
    Name,
    #[error("no Url in [Flatpak Ref]")]
    NoUrl,
    #[error("a Url other than Flathub's")]
    OtherSource,
}

impl Refusal {
    /// Whether the file names a source the store does not know (as opposed
    /// to a file that cannot be read as a `.flatpakref` at all).
    pub fn is_unknown_source(self) -> bool {
        matches!(self, Self::NoUrl | Self::OtherSource)
    }
}

/// The app the file at `path` names, if it names Flathub.
pub fn read(path: &FlatpakRefPath) -> Result<AppId, Refusal> {
    let fd = rustix::fs::open(
        path.as_path(),
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|errno| match errno {
        Errno::LOOP => Refusal::Link,
        _ => Refusal::Unreadable,
    })?;
    let file = File::from(fd);
    let meta = file.metadata().map_err(|_| Refusal::Unreadable)?;
    if !meta.is_file() {
        return Err(Refusal::NotRegular);
    }
    // The size is not trusted: the read itself is bounded.
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Refusal::Unreadable)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(Refusal::TooLarge);
    }
    let text = String::from_utf8(bytes).map_err(|_| Refusal::NotText)?;
    parse(&text)
}

/// The app a `.flatpakref`'s text names, if it names Flathub.
pub fn parse(text: &str) -> Result<AppId, Refusal> {
    let mut group: Option<&str> = None;
    let mut seen_group = false;
    let mut name = None;
    let mut url = None;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(header) = line.strip_prefix('[') {
            let header = header.strip_suffix(']').ok_or(Refusal::Malformed)?;
            if header == GROUP {
                if seen_group {
                    return Err(Refusal::Malformed);
                }
                seen_group = true;
            }
            group = Some(header);
            continue;
        }
        let (key, value) = line.split_once('=').ok_or(Refusal::Malformed)?;
        if group != Some(GROUP) {
            continue;
        }
        let slot = match key.trim_end() {
            "Name" => &mut name,
            "Url" => &mut url,
            _ => continue,
        };
        if slot.replace(value.trim_start()).is_some() {
            return Err(Refusal::Malformed);
        }
    }
    let name: AppId = name
        .ok_or(Refusal::Name)?
        .parse()
        .map_err(|_| Refusal::Name)?;
    if !is_flathub(url.ok_or(Refusal::NoUrl)?) {
        return Err(Refusal::OtherSource);
    }
    Ok(name)
}

/// Whether `text` is Flathub's repository, compared once both are parsed:
/// the scheme, user name, host, port, path and query must all match
/// [`FLATHUB_REPO`] (with or without its last `/`).
pub fn is_flathub(text: &str) -> bool {
    let Ok(url) = Url::parse(text) else {
        return false;
    };
    [FLATHUB_REPO, FLATHUB_REPO.trim_end_matches('/')]
        .iter()
        .filter_map(|known| Url::parse(known).ok())
        .any(|known| known == url)
}
