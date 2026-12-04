//! What the automatic updates read from Flatpak's answers, strictly: a line
//! or a value that is not as expected is a refusal, and a refused app stays
//! for the person to update. Pure: no process, no file.
//!
//! - [`parse_updates`]: `remote-ls --updates`'s `ref` and `origin` lines.
//! - [`parse_remote`]: a remote's refs and their options; a ref with any
//!   option (`eol=`, `eol-rebase=`) is no longer followed, and a line that is
//!   not a ref (with its options, when any line has some) is left out
//!   ([`parse_remote_listing`] counts them).
//! - [`parse_commit`]: `remote-info --show-commit`'s one commit.
//! - [`Metadata`]: a metadata key file, its runtime, and
//!   [`Metadata::added_permissions`], the conservative comparison that keeps
//!   an update asking for more than the installed app had (every part of
//!   every key counts, so a new way out of the app's own space, a new
//!   feature or a new bus name is an addition).

use std::collections::{BTreeMap, BTreeSet};

use crate::ident::{FlatpakKind, FlatpakRef, RemoteName, Sha256Hex};

/// The most apps one run looks at: more is refused whole.
pub const UPDATES_MAX: usize = 256;

/// Why an answer was not read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ParseError {
    #[error("not UTF-8")]
    NotText,
    #[error("a line is not as expected")]
    BadLine,
    #[error("the same ref twice")]
    Duplicate,
    #[error("more apps than one run takes")]
    TooMany,
}

fn text(bytes: &[u8]) -> Result<&str, ParseError> {
    std::str::from_utf8(bytes).map_err(|_| ParseError::NotText)
}

/// The non-empty lines, a header line of `titles` (Flatpak prints one on a
/// terminal only) left out.
fn rows<'a>(text: &'a str, titles: &'a str) -> impl Iterator<Item = &'a str> {
    text.lines()
        .filter(|line| !line.is_empty())
        .enumerate()
        .filter(move |(i, line)| !(*i == 0 && *line == titles))
        .map(|(_, line)| line)
}

/// One app with an update, and the remote it comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pending {
    pub reference: FlatpakRef,
    pub origin: RemoteName,
}

/// `remote-ls --user --updates --app --columns=ref,origin`: one app per
/// line, `ref<TAB>origin`. A runtime's line, a ref twice or a line of
/// another shape refuses the whole list.
pub fn parse_updates(stdout: &[u8]) -> Result<Vec<Pending>, ParseError> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for line in rows(text(stdout)?, "Ref\tOrigin") {
        let [reference, origin] = line.split('\t').collect::<Vec<_>>()[..] else {
            return Err(ParseError::BadLine);
        };
        let reference: FlatpakRef = reference.parse().map_err(|_| ParseError::BadLine)?;
        let origin: RemoteName = origin.parse().map_err(|_| ParseError::BadLine)?;
        if reference.kind() != FlatpakKind::App {
            return Err(ParseError::BadLine);
        }
        if !seen.insert(reference.clone()) {
            return Err(ParseError::Duplicate);
        }
        if out.len() == UPDATES_MAX {
            return Err(ParseError::TooMany);
        }
        out.push(Pending { reference, origin });
    }
    Ok(out)
}

/// Whether a remote still follows a ref.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Followed {
    Yes,
    /// It has options: end of life, or a rebase to another ref.
    EndOfLife,
}

/// The refs a remote offers, and how many lines of its list read as none.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RemoteListing {
    pub refs: BTreeMap<FlatpakRef, Followed>,
    /// The lines that were not a ref and its options (see [`parse_remote`]). A
    /// reader that concludes an app is not there must not do it when some
    /// line may have been it: an answer with such lines is not a complete
    /// list.
    pub left_out: usize,
}

/// `remote-ls --user --columns=ref,options -- <remote>`: every ref the
/// remote offers, `ref<TAB>options`. Flatpak trims the end of each row
/// (`g_strchomp`, flatpak-table-printer.c:358), so a followed ref, whose
/// options are empty, is the ref alone with no tab. Without `--all` it also
/// leaves out every ref the remote ended (flatpak-builtins-remote-ls.c:258),
/// so the real list (1.18.4, Flathub) is refs only, one per line.
///
/// The options column prints the remote's own text (`eol=…`) unescaped, so a
/// text with a line break in it makes lines that are no ref of the remote.
/// A ref alone is therefore read only when no line has options; once one has,
/// a line with no tab is left out. So is a ref with a tab and only blanks
/// after it: no row of Flatpak's ends so, and the text can make one for an
/// app whose own line is not printed. A line whose first part is not a ref is
/// left out too. Left out means not followed: it is
/// never a followed ref. [`parse_remote_listing`] counts those lines.
pub fn parse_remote(stdout: &[u8]) -> Result<BTreeMap<FlatpakRef, Followed>, ParseError> {
    parse_remote_listing(stdout).map(|listing| listing.refs)
}

/// [`parse_remote`], with the number of lines it left out.
pub fn parse_remote_listing(stdout: &[u8]) -> Result<RemoteListing, ParseError> {
    let mut out = BTreeMap::new();
    let mut left_out = 0;
    let lines: Vec<&str> = rows(text(stdout)?, "Ref\tOptions").collect();
    // Some remote text was printed: a line with no tab may be a piece of it.
    let any_options = lines.iter().any(|line| {
        line.split_once('\t')
            .is_some_and(|(_, o)| !o.trim().is_empty())
    });
    for line in lines {
        let (reference, options) = match line.split_once('\t') {
            // Flatpak trims the end of a row, so a tab with no options after
            // it is not a row of its own: it is a line of a remote's text.
            Some((_, options)) if options.trim().is_empty() => {
                left_out += 1;
                continue;
            }
            Some(split) => split,
            None if !any_options => (line, ""),
            None => {
                left_out += 1;
                continue;
            }
        };
        let Ok(reference) = reference.parse::<FlatpakRef>() else {
            left_out += 1;
            continue;
        };
        let followed = if options.trim().is_empty() {
            Followed::Yes
        } else {
            Followed::EndOfLife
        };
        // Listed twice (two arches' views of one ref): the worse wins.
        let entry = out.entry(reference).or_insert(followed);
        if followed == Followed::EndOfLife {
            *entry = Followed::EndOfLife;
        }
    }
    Ok(RemoteListing {
        refs: out,
        left_out,
    })
}

/// `remote-info --show-commit`: one line, the 64 hex digits of the commit.
pub fn parse_commit(stdout: &[u8]) -> Result<Sha256Hex, ParseError> {
    let text = text(stdout)?;
    let line = text.strip_suffix('\n').unwrap_or(text);
    line.parse().map_err(|_| ParseError::BadLine)
}

/// The sections whose keys say what the app is, not what it may reach.
fn describes_the_app(section: &str) -> bool {
    matches!(section, "Application" | "Runtime" | "ExtensionOf" | "Build")
        || section.starts_with("Extension ")
}

/// The items of a key file's list value, as GLib's `g_key_file_get_string_list`
/// reads it: cut at each `;` that is not escaped, an item then unescaped
/// (`\\` is `\`, `\s` a space, `\n`, `\t`, `\r`, and `\;` a `;` that stays in
/// the item). This is the first of the two levels Flatpak undoes: a
/// filesystem grant has its own escapes undone after this
/// (`split_entry` in `backend::flatpak::permissions`), so `ho\\me` in the
/// file is `ho\me` here and `home` there. An escape GLib refuses (`\x`, or a
/// `\` ending the item) is kept as it is. An empty item is left out; the
/// blanks around an item are not part of it.
fn list_items(value: &str) -> Vec<String> {
    let mut raw = Vec::new();
    let mut start = 0;
    let mut chars = value.char_indices();
    while let Some((at, c)) = chars.next() {
        match c {
            // The next character is escaped, a `;` too.
            '\\' => {
                chars.next();
            }
            ';' => {
                raw.push(&value[start..at]);
                start = at + 1;
            }
            _ => {}
        }
    }
    raw.push(&value[start..]);
    raw.into_iter()
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(unescape_item)
        .collect()
}

/// One list item with the escapes of [`list_items`] undone.
fn unescape_item(item: &str) -> String {
    let mut out = String::with_capacity(item.len());
    let mut chars = item.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('s') => out.push(' '),
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some(c @ ('\\' | ';')) => out.push(c),
            // Not an escape GLib reads: kept, so nothing is hidden.
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

/// A Flatpak metadata key file: `[section]` lines, then `key=value` lines;
/// `#` comments and blank lines left out. Each value is read as the list
/// of its `;`-separated items ([`list_items`]: the key file's escapes
/// undone), which is how every permission key is written.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Metadata {
    entries: BTreeMap<(String, String), BTreeSet<String>>,
}

impl Metadata {
    pub fn parse(stdout: &[u8]) -> Result<Self, ParseError> {
        let mut section: Option<String> = None;
        let mut entries: BTreeMap<(String, String), BTreeSet<String>> = BTreeMap::new();
        for line in text(stdout)?.lines().map(str::trim) {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
                if name.is_empty() {
                    return Err(ParseError::BadLine);
                }
                section = Some(name.to_string());
                continue;
            }
            let Some(section) = &section else {
                return Err(ParseError::BadLine);
            };
            let Some((key, value)) = line.split_once('=') else {
                return Err(ParseError::BadLine);
            };
            let key = key.trim();
            if key.is_empty() {
                return Err(ParseError::BadLine);
            }
            let parts = entries
                .entry((section.clone(), key.to_string()))
                .or_default();
            parts.extend(list_items(value));
            // A key with an empty value still counts: it is there.
            if value.trim().is_empty() {
                parts.insert(String::new());
            }
        }
        Ok(Self { entries })
    }

    /// The runtime the app runs on (`[Application] runtime=`), as a ref.
    pub fn runtime(&self) -> Option<FlatpakRef> {
        let parts = self
            .entries
            .get(&("Application".to_string(), "runtime".to_string()))?;
        let [runtime] = parts.iter().collect::<Vec<_>>()[..] else {
            return None;
        };
        format!("runtime/{runtime}").parse().ok()
    }

    /// Whether this (the new) metadata asks for anything `installed` does
    /// not: a part of a value, a key or a section that is new, outside the
    /// sections that describe the app; or a negation (`!…`) the installed
    /// app had and this one drops, which widens what it reaches. A change
    /// that only narrows still reads as new: it waits for the person too.
    pub fn added_permissions(&self, installed: &Metadata) -> bool {
        let none = BTreeSet::new();
        let keys: BTreeSet<&(String, String)> = self
            .entries
            .keys()
            .chain(installed.entries.keys())
            .collect();
        keys.into_iter()
            .filter(|(section, _)| !describes_the_app(section))
            .any(|key| {
                let new = self.entries.get(key).unwrap_or(&none);
                let old = installed.entries.get(key).unwrap_or(&none);
                new.iter().any(|part| !old.contains(part))
                    || old
                        .iter()
                        .any(|part| part.starts_with('!') && !new.contains(part))
            })
    }

    /// What the app may reach, as a review shows it: `[Context]`'s
    /// `shared`, `sockets`, `devices`, `filesystems`, `features` and
    /// `persistent`, and the bus names it may talk to or own on each bus.
    /// Bounded, cleaned of control characters; the flags (home, host, a way
    /// out of the app's own space, …) are read before any bound. Any other
    /// key that may grant something (a section Flatpak 1.18 reads as access,
    /// such as `[Policy …]`, `[USB Devices]` or `[X-DConf]`, one it may read
    /// later, or a `[Context]` key not listed above) is said by `unlisted`:
    /// the review then never says the app reaches nothing.
    pub fn permissions(&self) -> crate::backend::flatpak::PermissionSummary {
        let context = |key: &str| {
            self.entries
                .get(&("Context".to_string(), key.to_string()))
                .cloned()
                .unwrap_or_default()
        };
        // A bus name counts when any value of its key lets it talk or own.
        let bus = |section: &str| -> BTreeSet<String> {
            self.entries
                .iter()
                .filter(|((name, _), _)| name == section)
                .filter(|(_, values)| {
                    values
                        .iter()
                        .any(|value| matches!(value.as_str(), "talk" | "own"))
                })
                .map(|((_, name), _)| name.clone())
                .collect()
        };
        let mut summary = crate::backend::flatpak::PermissionSummary::from_reaches(
            context,
            &bus("Session Bus Policy"),
            &bus("System Bus Policy"),
        );
        // `unset-environment` only takes variables away and `[Environment]`
        // sets the app's own, inside its own space; `[Extra Data]` says what
        // to download at install, not what the app reaches.
        const READ: [&str; 7] = [
            "shared",
            "sockets",
            "devices",
            "filesystems",
            "features",
            "persistent",
            "unset-environment",
        ];
        let unread = |(section, key): &(String, String)| match section.as_str() {
            "Context" => !READ.contains(&key.as_str()),
            "Session Bus Policy" | "System Bus Policy" | "Environment" | "Extra Data" => false,
            other => !describes_the_app(other),
        };
        summary.unlisted = self.entries.keys().any(unread);
        summary
    }
}

#[cfg(test)]
mod tests;
