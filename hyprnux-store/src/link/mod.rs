//! Requests for a page from outside the window: the command line, and
//! another launch over the session bus (`bus/application.rs`). One pure,
//! bounded parser turns each into an [`OpenRequest`], which only ever names
//! a page: an app's page or a search. Nothing that arrives here can install,
//! remove, update or start an app, or change a setting.
//!
//! Every input is hostile:
//!
//! - **Caps.** At most [`INPUT_MAX`] bytes, checked first; no control
//!   character anywhere.
//! - **`hyprnux-store://app/<id>`, `appstream:<id>`, `appstream://<id>`.**
//!   The id is an [`AppId`] as `ident.rs` reads it, and nothing follows it:
//!   a `/`, `%`, `?` or `#` refuses the link.
//! - **`hyprnux-store://updates`.** The Updates screen, exactly this text
//!   after the scheme: no trailing `/`, no other case, no query or fragment
//!   (each is refused like any other unknown `hyprnux-store:` link).
//! - **`file://` to a `.flatpakref`.** An empty host or `localhost`, an
//!   absolute path whose percent escapes are decoded strictly (two hex digits;
//!   this path is the only place a link is decoded), no NUL once decoded, no
//!   empty, `.` or `..` segment. The file is not opened here: the app reads
//!   it later through [`flatpakref::read`].
//! - **Query strings and fragments are refused**, never ignored: a link that
//!   carries one is not a link the store wrote.
//! - **Search text.** Control and bidirectional formatting characters are
//!   removed, the rest trimmed and cut at [`SEARCH_MAX`] characters. An empty
//!   text is the empty search.
//!
//! The command line takes the same URIs, and a plain path to a
//! `.flatpakref`, which it writes as a `file://` URI and hands to the same
//! parser. Logs hold a link's text only in a debug build ([`shown`]).

pub mod flatpakref;
pub mod reads;
#[cfg(test)]
mod tests;

use std::fmt;
use std::path::{Component, Path, PathBuf};

use crate::ident::AppId;
use crate::invisible::is_bidi_control;

/// The longest link, search text or argument read, in bytes.
pub const INPUT_MAX: usize = 2048;
/// The longest search text kept, in characters.
pub const SEARCH_MAX: usize = 256;
/// The longest activation token kept, in bytes.
pub const TOKEN_MAX: usize = 256;

/// The store's own scheme.
pub const SCHEME: &str = "hyprnux-store";
/// What follows `hyprnux-store:` for an app's page.
const APP_PREFIX: &str = "//app/";
/// What follows `hyprnux-store:` for the Updates screen, and nothing else.
const UPDATES_REST: &str = "//updates";
/// The only file a link may name.
pub const FLATPAKREF_SUFFIX: &str = ".flatpakref";

/// A page asked for from outside the window. Never an action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenRequest {
    /// The page of this app (an unknown id shows the page that says so).
    App(AppId),
    /// The search for this text, cleaned; empty is the empty search.
    Search(String),
    /// A `.flatpakref` to read: its app's page if it names Flathub.
    FlatpakRef(FlatpakRefPath),
    /// The updates (the `updates` action, as the updates notification's
    /// « Open » sends it).
    Updates,
    /// The Sources screen (the `sources` action).
    Sources,
}

/// The path of a `.flatpakref`, as [`parse_uri`] accepts it: absolute, no
/// empty, `.` or `..` segment, no NUL, ending in [`FLATPAKREF_SUFFIX`].
/// Only this module builds one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlatpakRefPath(PathBuf);

impl FlatpakRefPath {
    pub fn as_path(&self) -> &Path {
        &self.0
    }
}

/// Why a link was refused. No variant carries the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum LinkError {
    #[error("longer than {INPUT_MAX} bytes")]
    TooLong,
    #[error("a control character")]
    Control,
    #[error("not a hyprnux-store:, appstream: or file: link")]
    Scheme,
    #[error("not an app id")]
    BadId,
    #[error("a query string")]
    Query,
    #[error("a fragment")]
    Fragment,
    #[error("a percent escape where none is taken, or a malformed one")]
    Percent,
    #[error("a file on another computer")]
    Host,
    #[error("not an absolute path")]
    NotAbsolute,
    #[error("an empty, '.' or '..' part in the path")]
    DotPart,
    #[error("a NUL byte in the path")]
    Nul,
    #[error("a path that is not UTF-8 once decoded")]
    NotText,
    #[error("not a .flatpakref file")]
    NotFlatpakRef,
    #[error("the current folder is unknown")]
    NoCurrentDir,
}

/// The text of a link or a search for a log: itself in a debug build,
/// a placeholder in a release build (links and searches are the person's).
pub fn shown(text: &str) -> &str {
    if cfg!(debug_assertions) {
        text
    } else {
        "(hidden)"
    }
}

/// Caps every input shares: the length first, then no control character.
fn check_input(text: &str) -> Result<(), LinkError> {
    if text.len() > INPUT_MAX {
        return Err(LinkError::TooLong);
    }
    if text.chars().any(char::is_control) {
        return Err(LinkError::Control);
    }
    Ok(())
}

/// A URI's scheme (lower-cased) and what follows its `:`, if `text` starts
/// with one (`[A-Za-z][A-Za-z0-9+.-]*:`).
fn split_scheme(text: &str) -> Option<(String, &str)> {
    let (scheme, rest) = text.split_once(':')?;
    let mut chars = scheme.chars();
    let first = chars.next()?;
    let valid = first.is_ascii_alphabetic()
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'));
    valid.then(|| (scheme.to_ascii_lowercase(), rest))
}

/// A link: `hyprnux-store://app/<id>`, `hyprnux-store://updates`,
/// `appstream:<id>`, `appstream://<id>` or a `file://` URI of a
/// `.flatpakref`.
pub fn parse_uri(text: &str) -> Result<OpenRequest, LinkError> {
    check_input(text)?;
    let (scheme, rest) = split_scheme(text).ok_or(LinkError::Scheme)?;
    match scheme.as_str() {
        SCHEME => {
            if rest == UPDATES_REST {
                return Ok(OpenRequest::Updates);
            }
            let id = rest.strip_prefix(APP_PREFIX).ok_or(LinkError::Scheme)?;
            app_id(id).map(OpenRequest::App)
        }
        "appstream" => {
            let id = rest.strip_prefix("//").unwrap_or(rest);
            app_id(id).map(OpenRequest::App)
        }
        "file" => file_path(rest).map(OpenRequest::FlatpakRef),
        _ => Err(LinkError::Scheme),
    }
}

/// The id at the end of a link: nothing may follow it.
fn app_id(text: &str) -> Result<AppId, LinkError> {
    if text.contains('?') {
        return Err(LinkError::Query);
    }
    if text.contains('#') {
        return Err(LinkError::Fragment);
    }
    if text.contains('%') {
        return Err(LinkError::Percent);
    }
    text.parse().map_err(|_| LinkError::BadId)
}

/// What follows `file:`: `//`, an empty or `localhost` host, then the path.
fn file_path(rest: &str) -> Result<FlatpakRefPath, LinkError> {
    let rest = rest.strip_prefix("//").ok_or(LinkError::NotAbsolute)?;
    if rest.contains('?') {
        return Err(LinkError::Query);
    }
    if rest.contains('#') {
        return Err(LinkError::Fragment);
    }
    let slash = rest.find('/').ok_or(LinkError::NotAbsolute)?;
    let (host, path) = rest.split_at(slash);
    if !(host.is_empty() || host.eq_ignore_ascii_case("localhost")) {
        return Err(LinkError::Host);
    }
    let path = percent_decode(path)?;
    plain_flatpakref(path)
}

/// `text` with each `%XX` turned into its byte: two hex digits or the link
/// is refused, a NUL is refused, and the result must be UTF-8.
fn percent_decode(text: &str) -> Result<String, LinkError> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let byte = if bytes[at] == b'%' {
            let hex = bytes.get(at + 1..at + 3).ok_or(LinkError::Percent)?;
            let hex = std::str::from_utf8(hex).map_err(|_| LinkError::Percent)?;
            if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(LinkError::Percent);
            }
            at += 3;
            u8::from_str_radix(hex, 16).map_err(|_| LinkError::Percent)?
        } else {
            at += 1;
            bytes[at - 1]
        };
        if byte == 0 {
            return Err(LinkError::Nul);
        }
        out.push(byte);
    }
    let text = String::from_utf8(out).map_err(|_| LinkError::NotText)?;
    // A decoded control character is refused like a raw one.
    if text.chars().any(char::is_control) {
        return Err(LinkError::Control);
    }
    Ok(text)
}

/// A decoded path: absolute, plain segments only, a `.flatpakref` file.
fn plain_flatpakref(path: String) -> Result<FlatpakRefPath, LinkError> {
    let Some(rest) = path.strip_prefix('/') else {
        return Err(LinkError::NotAbsolute);
    };
    if rest
        .split('/')
        .any(|segment| segment.is_empty() || segment == "." || segment == "..")
    {
        return Err(LinkError::DotPart);
    }
    let name = rest.rsplit('/').next().unwrap_or(rest);
    if name.len() <= FLATPAKREF_SUFFIX.len() || !name.ends_with(FLATPAKREF_SUFFIX) {
        return Err(LinkError::NotFlatpakRef);
    }
    Ok(FlatpakRefPath(PathBuf::from(path)))
}

/// A command-line argument: a link, or a plain path to a `.flatpakref`
/// (relative to `cwd`, asked only for a relative path), written as a
/// `file://` URI and read by [`parse_uri`] like any other.
pub fn parse_argument(
    text: &str,
    cwd: impl FnOnce() -> Option<PathBuf>,
) -> Result<OpenRequest, LinkError> {
    check_input(text)?;
    if split_scheme(text).is_some() {
        return parse_uri(text);
    }
    let joined = if text.starts_with('/') {
        PathBuf::from(text)
    } else {
        cwd().ok_or(LinkError::NoCurrentDir)?.join(text)
    };
    // A `.` typed on the command line is dropped (`./app.flatpakref`), a
    // `..` refused; the URI parser is strict about both.
    let mut plain = PathBuf::new();
    for part in joined.components() {
        match part {
            Component::RootDir => plain.push("/"),
            Component::Normal(name) => plain.push(name),
            Component::CurDir => {}
            Component::ParentDir | Component::Prefix(_) => return Err(LinkError::DotPart),
        }
    }
    parse_uri(&file_uri(plain.to_str().ok_or(LinkError::NotText)?))
}

/// `path` as a `file://` URI: every byte but the unreserved ones and `/`
/// percent-encoded.
pub fn file_uri(path: &str) -> String {
    let mut uri = String::from("file://");
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'/') {
            uri.push(byte as char);
        } else {
            uri.push_str(&format!("%{byte:02X}"));
        }
    }
    uri
}

/// The URI another launch sends for `request`; a search, the updates and
/// the Sources screen go as the `search`, `updates` and `sources` actions
/// instead (`None`).
pub fn to_uri(request: &OpenRequest) -> Option<String> {
    match request {
        OpenRequest::App(id) => Some(format!("{SCHEME}:{APP_PREFIX}{id}")),
        OpenRequest::FlatpakRef(path) => path.as_path().to_str().map(file_uri),
        OpenRequest::Search(_) | OpenRequest::Updates | OpenRequest::Sources => None,
    }
}

/// A search for `text`: refused past [`INPUT_MAX`] bytes, then control and
/// bidirectional formatting characters removed, the rest trimmed and cut
/// at [`SEARCH_MAX`] characters.
pub fn search(text: &str) -> Result<OpenRequest, LinkError> {
    if text.len() > INPUT_MAX {
        return Err(LinkError::TooLong);
    }
    let kept: String = text
        .chars()
        .filter(|c| !c.is_control() && !is_bidi_control(*c))
        .collect();
    Ok(OpenRequest::Search(
        kept.trim()
            .chars()
            .take(SEARCH_MAX)
            .collect::<String>()
            .trim_end()
            .to_string(),
    ))
}

/// The actions another launch may ask for by name (`ActivateAction`).
pub const ACTION_SEARCH: &str = "search";
/// The updates, with no parameter.
pub const ACTION_UPDATES: &str = "updates";
/// The Sources screen, with no parameter.
pub const ACTION_SOURCES: &str = "sources";
/// Names kept for pages that do not exist yet: they open nothing.
pub const RESERVED_ACTIONS: &[&str] = &["toolbox"];

/// What an action asks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// A page to open.
    Open(OpenRequest),
    /// A name kept for a page to come: nothing opens.
    Reserved,
    /// Any other name, or a parameter the action does not take: nothing
    /// opens.
    Ignored,
}

/// The action `name`, with `parameter` when the call carried exactly one
/// string (`None` for no parameter or any other shape).
pub fn action(name: &str, parameter: Option<&str>) -> Action {
    match (name, parameter) {
        (ACTION_SEARCH, Some(text)) => search(text).map_or(Action::Ignored, Action::Open),
        (ACTION_UPDATES, None) => Action::Open(OpenRequest::Updates),
        (ACTION_SOURCES, None) => Action::Open(OpenRequest::Sources),
        (name, _) if RESERVED_ACTIONS.contains(&name) => Action::Reserved,
        _ => Action::Ignored,
    }
}

/// An `activation-token` from the caller (`platform_data`, or the
/// `XDG_ACTIVATION_TOKEN` a launcher gave this process): 1 to [`TOKEN_MAX`]
/// printable ASCII bytes. Kept only for xdg-activation.
#[derive(Clone, PartialEq, Eq)]
pub struct ActivationToken(String);

impl ActivationToken {
    pub fn parse(text: &str) -> Option<Self> {
        let valid = !text.is_empty()
            && text.len() <= TOKEN_MAX
            && text.bytes().all(|byte| byte.is_ascii_graphic());
        valid.then(|| Self(text.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A token is a credential of sorts: it never reaches a log.
impl fmt::Debug for ActivationToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ActivationToken(..)")
    }
}

/// What reaches the window from outside: maybe a page, and the caller's
/// activation token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Incoming {
    pub request: Option<OpenRequest>,
    pub token: Option<ActivationToken>,
}
