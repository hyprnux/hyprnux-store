//! The desktop-entry reader: the facts the classifier needs from the text of
//! a `.desktop` file ([`DesktopEntry`]), and nothing else. Nothing here
//! opens a file: [`parse`] reads the bytes it is given, so whoever reads
//! the folders of a package or of the applications folders decides where
//! they come from.
//!
//! **Everything read is untrusted.** A package or a snap ships the text, so
//! the reader is bounded ([`MAX_BYTES`], [`MAX_LINE_BYTES`], [`MAX_KEYS`]) and
//! refuses what it cannot read as one file's worth of text: input that is
//! not UTF-8, or holds a NUL byte, or has no `[Desktop Entry]` group, or has
//! it twice (group names are unique, and two readers must not see different
//! entries in one file). Only that group is read; `[Desktop Action …]` and every other group are
//! skipped. `Name`, `Icon` and `Exec` are only checked for being there, and
//! never interpreted (the store never runs or expands an `Exec` line).
//!
//! Tolerant otherwise, as the desktop-entry specification asks of readers: a
//! line that is neither a group, a comment nor `key=value` is ignored, a
//! localized key (`Name[fr]`) is skipped, a key given twice keeps its last
//! value (what GLib's key file does), a value is `true` or `1` for a
//! boolean.

/// Longest text read: far above the real files (the 65 checked, of KDE, Xfce,
/// LXQt and others, stay under 21 KiB with every translation).
pub const MAX_BYTES: usize = 256 * 1024;
/// Longest line, in bytes (the longest of those files is 555).
pub const MAX_LINE_BYTES: usize = 16 * 1024;
/// Most keys read in the `[Desktop Entry]` group, localized ones included
/// (the most in one of those files is 252).
pub const MAX_KEYS: usize = 4096;

/// The desktop name `OnlyShowIn` and `NotShowIn` are judged against: what
/// `XDG_CURRENT_DESKTOP` holds in a Hyprland session.
pub const SESSION: &str = "Hyprland";

/// The group the reader keeps.
const GROUP: &str = "Desktop Entry";

/// Why a text is not read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum DesktopError {
    #[error("the desktop file is larger than {MAX_BYTES} bytes")]
    TooLarge,
    #[error("the desktop file is not UTF-8 text")]
    NotUtf8,
    #[error("the desktop file holds a NUL byte")]
    NulByte,
    #[error("a line of the desktop file is longer than {MAX_LINE_BYTES} bytes")]
    LineTooLong,
    #[error("the desktop file has more than {MAX_KEYS} keys")]
    TooManyKeys,
    #[error("the desktop file has no [Desktop Entry] group")]
    NoDesktopEntry,
    #[error("the desktop file has two [Desktop Entry] groups")]
    DuplicateGroup,
}

/// What a desktop file says, as far as sorting an app goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DesktopEntry {
    /// `Type=Application`.
    pub application: bool,
    pub no_display: bool,
    pub hidden: bool,
    /// Neither `OnlyShowIn` leaves [`SESSION`] out nor `NotShowIn` names it.
    pub shown_in_session: bool,
    pub terminal: bool,
    /// A non-empty `Name`, `Icon`, `Exec`: only that it is there.
    pub has_name: bool,
    pub has_icon: bool,
    pub has_exec: bool,
}

impl DesktopEntry {
    /// An entry the session's launcher lists: an application with a name
    /// and a command, not hidden, shown in this session.
    pub fn launchable(&self) -> bool {
        self.application
            && !self.no_display
            && !self.hidden
            && self.shown_in_session
            && self.has_name
            && self.has_exec
    }

    /// A [`launchable`](Self::launchable) entry that runs in a text window.
    pub fn terminal_app(&self) -> bool {
        self.launchable() && self.terminal
    }
}

/// The values of the keys the reader looks at, as written, the last of
/// each.
#[derive(Default)]
struct Keys<'a> {
    kind: Option<&'a str>,
    name: Option<&'a str>,
    icon: Option<&'a str>,
    exec: Option<&'a str>,
    no_display: Option<&'a str>,
    hidden: Option<&'a str>,
    only_show_in: Option<&'a str>,
    not_show_in: Option<&'a str>,
    terminal: Option<&'a str>,
}

/// Reads the `[Desktop Entry]` group of `input`, the text of one desktop
/// file.
pub fn parse(input: impl AsRef<[u8]>) -> Result<DesktopEntry, DesktopError> {
    let bytes = input.as_ref();
    if bytes.len() > MAX_BYTES {
        return Err(DesktopError::TooLarge);
    }
    let text = std::str::from_utf8(bytes).map_err(|_| DesktopError::NotUtf8)?;
    if text.contains('\0') {
        return Err(DesktopError::NulByte);
    }

    let mut keys = Keys::default();
    let mut found = false;
    let mut in_entry = false;
    let mut count = 0;
    for raw in text.split('\n') {
        if raw.len() > MAX_LINE_BYTES {
            return Err(DesktopError::LineTooLong);
        }
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') {
            in_entry = line
                .strip_suffix(']')
                .is_some_and(|name| &name[1..] == GROUP);
            if in_entry && found {
                return Err(DesktopError::DuplicateGroup);
            }
            found |= in_entry;
            continue;
        }
        if !in_entry {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        count += 1;
        if count > MAX_KEYS {
            return Err(DesktopError::TooManyKeys);
        }
        let value = Some(value.trim());
        match key.trim() {
            "Type" => keys.kind = value,
            "Name" => keys.name = value,
            "Icon" => keys.icon = value,
            "Exec" => keys.exec = value,
            "NoDisplay" => keys.no_display = value,
            "Hidden" => keys.hidden = value,
            "OnlyShowIn" => keys.only_show_in = value,
            "NotShowIn" => keys.not_show_in = value,
            "Terminal" => keys.terminal = value,
            _ => {}
        }
    }
    if !found {
        return Err(DesktopError::NoDesktopEntry);
    }

    let flag = |value: Option<&str>| matches!(value, Some("true" | "1"));
    let present = |value: Option<&str>| value.is_some_and(|text| !text.is_empty());
    let names_session = |list: &str| list.split(';').any(|desktop| desktop == SESSION);
    // `OnlyShowIn` present but empty lists no desktop, so it hides the entry
    // everywhere; `NotShowIn` only hides it where it names the session.
    let shown_in_session =
        keys.only_show_in.is_none_or(names_session) && !keys.not_show_in.is_some_and(names_session);
    Ok(DesktopEntry {
        application: keys.kind == Some("Application"),
        no_display: flag(keys.no_display),
        hidden: flag(keys.hidden),
        shown_in_session,
        terminal: flag(keys.terminal),
        has_name: present(keys.name),
        has_icon: present(keys.icon),
        has_exec: present(keys.exec),
    })
}

#[cfg(test)]
mod tests;
