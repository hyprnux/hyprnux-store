//! The person's remotes, as `flatpak remotes --user --json` lists them:
//! bounded, strict, the same meaning as Settings' reader
//! (`hyprnux-settings/src/flatpak/parse.rs`).
//!
//! The JSON form is read, never the column form: a remote's title is
//! printed there as it is, newlines and tabs included, and a title can
//! forge whole rows.

use std::collections::BTreeSet;

use serde::Deserialize;

use super::{FlatpakReadError, UserRemote};
use crate::ident::RemoteName;

/// The biggest `remotes` output read (the argv's own stdout cap), and its
/// most remotes.
pub const MAX_REMOTES_BYTES: usize = 256 * 1024;
pub const MAX_REMOTES: usize = 64;
/// The longest address, in bytes.
const MAX_URL: usize = 2048;
/// The longest title shown, in characters (a longer one is not shown).
const MAX_TITLE_CHARS: usize = 128;
/// The longest option word.
const MAX_OPTION: usize = 32;

/// One element of the `remotes` array: the four columns asked, nothing
/// else.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRemote {
    name: String,
    title: String,
    url: String,
    options: String,
}

/// The remotes of `Remotes`' JSON: `[{name, title, url, options}]`, no other
/// field; bounded in bytes ([`MAX_REMOTES_BYTES`]) and count
/// ([`MAX_REMOTES`]); each name a valid, unique remote's, each address of
/// the shape of one, each option a word of `[a-z0-9-]` (of which `disabled`
/// and `no-gpg-verify` are read, `user` allowed and `system` refused: the
/// run is `--user`). A title of `-` is none. Anything else is
/// [`FlatpakReadError::Malformed`], and nothing of it is kept.
pub fn parse_user_remotes(bytes: &[u8]) -> Result<Vec<UserRemote>, FlatpakReadError> {
    if bytes.len() > MAX_REMOTES_BYTES {
        return Err(FlatpakReadError::Malformed);
    }
    let raw: Vec<RawRemote> =
        serde_json::from_slice(bytes).map_err(|_| FlatpakReadError::Malformed)?;
    if raw.len() > MAX_REMOTES {
        return Err(FlatpakReadError::Malformed);
    }
    let mut seen = BTreeSet::new();
    let mut remotes = Vec::with_capacity(raw.len());
    for raw in raw {
        let name: RemoteName = raw.name.parse().map_err(|_| FlatpakReadError::Malformed)?;
        if !seen.insert(name.clone()) {
            return Err(FlatpakReadError::Malformed);
        }
        let options = Options::parse(&raw.options)?;
        if !address_ok(&raw.url) {
            return Err(FlatpakReadError::Malformed);
        }
        remotes.push(UserRemote {
            name,
            title: shown_title(&raw.title),
            url: raw.url,
            disabled: options.disabled,
            verified: !options.no_gpg_verify,
        });
    }
    Ok(remotes)
}

/// The option words that are read.
#[derive(Default)]
struct Options {
    disabled: bool,
    no_gpg_verify: bool,
}

impl Options {
    fn parse(text: &str) -> Result<Self, FlatpakReadError> {
        let mut options = Self::default();
        if text.is_empty() {
            return Ok(options);
        }
        for word in text.split(',') {
            let word_ok = (1..=MAX_OPTION).contains(&word.len())
                && word
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
            if !word_ok {
                return Err(FlatpakReadError::Malformed);
            }
            match word {
                "disabled" => options.disabled = true,
                "no-gpg-verify" => options.no_gpg_verify = true,
                // The run is `--user`: a remote that says it is the
                // system's is not what was asked for.
                "system" => return Err(FlatpakReadError::Malformed),
                // `user`, `no-enumerate`, `no-use-for-deps` and the like
                // change nothing the store reads.
                _ => {}
            }
        }
        Ok(options)
    }
}

/// `title` as shown: none for Flatpak's `-`, an empty, over-long or
/// control-character one (a title may come from the remote's own
/// metadata).
fn shown_title(title: &str) -> Option<String> {
    let shown = title != "-"
        && !title.is_empty()
        && title.chars().count() <= MAX_TITLE_CHARS
        && !title.chars().any(char::is_control);
    shown.then(|| title.to_owned())
}

/// Whether `url` has the shape of an address: 1 to [`MAX_URL`] bytes, no
/// whitespace or control character, `scheme://` first with a scheme of
/// `[a-z][a-z0-9+.-]*`.
fn address_ok(url: &str) -> bool {
    let shape_ok = (1..=MAX_URL).contains(&url.len())
        && !url.chars().any(|c| c.is_whitespace() || c.is_control());
    let scheme_ok = url.split_once("://").is_some_and(|(scheme, _)| {
        let mut bytes = scheme.bytes();
        bytes.next().is_some_and(|b| b.is_ascii_lowercase())
            && bytes.all(|b| {
                b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'+' | b'.' | b'-')
            })
    });
    shape_ok && scheme_ok
}
