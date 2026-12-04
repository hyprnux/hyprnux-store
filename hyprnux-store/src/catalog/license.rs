//! What a package's license entries say, as a short label and a verdict: the
//! classifier behind the « Libre » filter and the license on the cards.
//!
//! **Input.** The `%LICENSE%` entries as pacman ships them: since 2023 Arch
//! writes SPDX identifiers and expressions (`GPL-2.0-or-later`,
//! `MIT OR Apache-2.0`, `GPL-2.0-only WITH Linux-syscall-note`,
//! `LicenseRef-foo`), and older packages still carry the legacy names
//! (`GPL2`, `custom`, `custom:Some License`). AppStream's
//! `<project_license>` is one more such expression. Everything is untrusted
//! text: the classifier is pure, allocates in proportion to its bounded
//! input and never panics.
//!
//! **Output.** A [`License`]: a short text (`GPL 2+`, `MIT / Apache 2.0`) and a
//! [`LicenseKind`]. `Free` means approved by the OSI or listed as free by the
//! FSF ([`table`] says where its ids come from), `NonFree` only what an id
//! itself states, and `Unknown` everything else. **Nothing is ever guessed
//! free**: an id the table does not hold, a `LicenseRef-*`, a `custom` entry
//! and an expression that does not parse are `Unknown`.
//!
//! **The rules** (SPDX's grammar: `WITH` binds tighter than `AND`, which
//! binds tighter than `OR`; parentheses group; ids compare without case):
//!
//! - `A OR B` is free when any branch is free, non free when every branch is,
//!   else unknown (the unknown branch might be the free one);
//! - `A AND B` is free only when every part is, non free when any part is
//!   (that part alone restricts the whole), else unknown;
//! - `A WITH E` is free when `A` is free and `E` is an exception of the table
//!   (they only add permissions), non free when `A` is, else unknown;
//! - several entries of one package are read as `AND`: free only when all
//!   are, so a dual-licensed package written as two entries can read unknown
//!   rather than free;
//! - more entries than [`MAX_ENTRIES`] cannot all be read, so the answer is
//!   never free.
//!
//! **Bounds.** An entry is read up to [`MAX_ENTRY_BYTES`] (longer is unknown,
//! shown cut), an expression has at most [`MAX_TOKENS`] words and
//! parentheses and [`MAX_DEPTH`] levels of them, so the recursion is
//! shallow. The text is cut at [`MAX_TEXT_CHARS`].
//!
//! **The text.** A known id shows its table name, an unknown one its own
//! words (without `LicenseRef-`, `custom:` or a document prefix). `OR` reads
//! ` / `, `AND` reads ` & ` and `WITH` reads ` + `, so the text is the same in
//! every language; a list shows its first two entries and `+N` for the rest.

mod table;

#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use table::{Row, EXCEPTIONS, LICENSES, NON_FREE_PREFIXES};

/// The most entries read from one package; the first ones, and the verdict
/// is never free when there are more.
pub const MAX_ENTRIES: usize = 64;
/// The longest entry read.
pub const MAX_ENTRY_BYTES: usize = 256;
/// The most words and parentheses read in one expression.
pub const MAX_TOKENS: usize = 64;
/// The deepest nesting of parentheses read.
pub const MAX_DEPTH: usize = 8;
/// The longest text, in characters; a longer one ends with an ellipsis.
pub const MAX_TEXT_CHARS: usize = 48;

/// What a license entry is worth to someone who wants free software.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LicenseKind {
    /// Approved by the OSI or listed as free by the FSF.
    Free,
    /// An id that states a restriction (non commercial, no derivatives).
    NonFree,
    /// Not known, or not understood. Never counted as free.
    Unknown,
}

impl LicenseKind {
    /// How far the kind can be trusted: lower is less. [`License::least_free`]
    /// keeps the lowest.
    fn trust(self) -> u8 {
        match self {
            Self::NonFree => 0,
            Self::Unknown => 1,
            Self::Free => 2,
        }
    }
}

/// A classified license: the label a card shows and the verdict.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct License {
    /// At most [`MAX_TEXT_CHARS`] characters (and an ellipsis), printable
    /// ASCII apart from that.
    pub text: String,
    pub kind: LicenseKind,
    /// The packager declared one license, and it is only « custom » (the
    /// legacy `custom` or `custom:<name>`, or an SPDX `LicenseRef-*`): a
    /// license of its own, which the store does not know.
    pub custom: bool,
}

impl License {
    /// The less free of two licenses (a card of several packages shows the
    /// one that matters for a filter): the lower [`LicenseKind`], the first
    /// one on a tie.
    pub fn least_free(self, other: Self) -> Self {
        if other.kind.trust() < self.kind.trust() {
            other
        } else {
            self
        }
    }
}

/// Classifies the `entries` of one package (see the module docs). `None`
/// when there is nothing to show: no entry, or only blank ones.
pub fn classify<'a>(entries: impl IntoIterator<Item = &'a str>) -> Option<License> {
    let mut entries = entries.into_iter();
    let mut evaluated: Vec<Evaluated> = entries
        .by_ref()
        .take(MAX_ENTRIES)
        .filter_map(entry)
        .collect();
    // An entry that was not read could be the one that is not free.
    let unread = entries.next().is_some();
    if evaluated.is_empty() {
        return None;
    }
    let mut kind = all_of(evaluated.iter().map(|e| e.kind));
    if unread && kind == LicenseKind::Free {
        kind = LicenseKind::Unknown;
    }
    let more = evaluated.len().saturating_sub(2);
    let several = evaluated.len() > 1;
    let evaluated_custom = evaluated.first().is_some_and(|e| e.custom);
    evaluated.truncate(2);
    // An `OR` beside another entry is grouped, so the text means what it says.
    let mut text = evaluated
        .into_iter()
        .map(|e| {
            if several && e.or {
                format!("({})", e.text)
            } else {
                e.text
            }
        })
        .collect::<Vec<_>>()
        .join(" & ");
    if more > 0 {
        text.push_str(&format!(" +{more}"));
    }
    Some(License {
        text: cut(&text),
        kind,
        custom: !several && evaluated_custom,
    })
}

/// One entry, read.
struct Evaluated {
    text: String,
    kind: LicenseKind,
    /// The entry is an `OR` of several licenses.
    or: bool,
    /// The entry is a lone `custom` or `LicenseRef-*`.
    custom: bool,
}

/// One entry. `None` when it has nothing visible.
fn entry(text: &str) -> Option<Evaluated> {
    let text = text.trim();
    let shown = plain(text);
    if shown.is_empty() {
        return None;
    }
    let unknown = |text: String| {
        Some(Evaluated {
            text: cut(&text),
            kind: LicenseKind::Unknown,
            or: false,
            custom: false,
        })
    };
    if text.len() > MAX_ENTRY_BYTES {
        return unknown(shown);
    }
    if let Some(rest) = custom(text) {
        return unknown(if rest.is_empty() {
            "Custom".to_string()
        } else {
            rest
        })
        .map(|e| Evaluated { custom: true, ..e });
    }
    match parse(text) {
        Some(expr) => Some(Evaluated {
            text: cut(&expr.text()),
            kind: expr.kind(),
            or: matches!(expr, Expr::Or(_)),
            custom: matches!(expr, Expr::Id(id) if is_license_ref(id)),
        }),
        None => unknown(shown),
    }
}

/// The printable ASCII of `text` (the rest is dropped), trimmed.
fn plain(text: &str) -> String {
    let kept: String = text
        .chars()
        .filter(|c| c.is_ascii_graphic() || *c == ' ')
        .collect();
    kept.trim().to_string()
}

/// What follows the legacy `custom` marker (`custom`, `custom:Some License`),
/// without quotes; `None` when the entry does not start with it.
fn custom(text: &str) -> Option<String> {
    let head = text.get(..6)?;
    if !head.eq_ignore_ascii_case("custom") {
        return None;
    }
    let rest = &text[6..];
    let rest = match rest.strip_prefix(':') {
        Some(rest) => rest,
        None if rest.is_empty() => rest,
        None => return None,
    };
    Some(plain(rest).trim_matches('"').trim().to_string())
}

/// `text` cut to [`MAX_TEXT_CHARS`], with an ellipsis when it was longer.
fn cut(text: &str) -> String {
    let mut chars = text.chars();
    let mut kept: String = chars.by_ref().take(MAX_TEXT_CHARS).collect();
    if chars.next().is_some() {
        kept.push('\u{2026}');
    }
    kept
}

/// `AND` over kinds: free only when all are, non free when any is.
fn all_of(kinds: impl Iterator<Item = LicenseKind>) -> LicenseKind {
    let (mut all_free, mut any_non_free) = (true, false);
    for kind in kinds {
        all_free &= kind == LicenseKind::Free;
        any_non_free |= kind == LicenseKind::NonFree;
    }
    if any_non_free {
        LicenseKind::NonFree
    } else if all_free {
        LicenseKind::Free
    } else {
        LicenseKind::Unknown
    }
}

/// `OR` over kinds: free when any is, non free when all are.
fn any_of(kinds: impl Iterator<Item = LicenseKind>) -> LicenseKind {
    let (mut any_free, mut all_non_free) = (false, true);
    for kind in kinds {
        any_free |= kind == LicenseKind::Free;
        all_non_free &= kind == LicenseKind::NonFree;
    }
    if any_free {
        LicenseKind::Free
    } else if all_non_free {
        LicenseKind::NonFree
    } else {
        LicenseKind::Unknown
    }
}

/// A license expression, as SPDX's grammar builds it.
#[derive(Debug, PartialEq, Eq)]
enum Expr<'a> {
    Id(&'a str),
    With(&'a str, &'a str),
    And(Vec<Expr<'a>>),
    Or(Vec<Expr<'a>>),
}

impl Expr<'_> {
    fn kind(&self) -> LicenseKind {
        match self {
            Self::Id(id) => known(id).map_or(LicenseKind::Unknown, |(_, kind)| kind),
            Self::With(id, exception) => match known(id) {
                Some((_, LicenseKind::NonFree)) => LicenseKind::NonFree,
                Some((_, LicenseKind::Free)) if is_exception(exception) => LicenseKind::Free,
                _ => LicenseKind::Unknown,
            },
            Self::And(parts) => all_of(parts.iter().map(Expr::kind)),
            Self::Or(parts) => any_of(parts.iter().map(Expr::kind)),
        }
    }

    /// The text: an `OR` inside an `AND` is parenthesized, as it must be to
    /// mean what it says.
    fn text(&self) -> String {
        match self {
            Self::Id(id) => id_text(id),
            Self::With(id, exception) => format!("{} + {exception}", id_text(id)),
            Self::And(parts) => parts
                .iter()
                .map(|part| match part {
                    Self::Or(_) => format!("({})", part.text()),
                    _ => part.text(),
                })
                .collect::<Vec<_>>()
                .join(" & "),
            Self::Or(parts) => parts.iter().map(Expr::text).collect::<Vec<_>>().join(" / "),
        }
    }
}

/// The table's rows by lower case id.
fn index() -> &'static HashMap<String, &'static Row> {
    static INDEX: OnceLock<HashMap<String, &'static Row>> = OnceLock::new();
    INDEX.get_or_init(|| {
        LICENSES
            .iter()
            .map(|row| (row.id.to_ascii_lowercase(), row))
            .collect()
    })
}

fn is_exception(id: &str) -> bool {
    static SET: OnceLock<HashSet<String>> = OnceLock::new();
    SET.get_or_init(|| {
        EXCEPTIONS
            .iter()
            .map(|id| id.to_ascii_lowercase())
            .collect()
    })
    .contains(&id.to_ascii_lowercase())
}

/// What the table says of `id`: its text and kind. `None` for an id it does
/// not hold.
fn known(id: &str) -> Option<(String, LicenseKind)> {
    let lower = id.to_ascii_lowercase();
    if let Some(row) = index().get(&lower) {
        return Some((row.text.to_string(), row.kind));
    }
    NON_FREE_PREFIXES
        .iter()
        .any(|prefix| lower.starts_with(prefix))
        .then(|| (id.to_string(), LicenseKind::NonFree))
}

/// Whether `id` is an SPDX `LicenseRef-*` (or `DocumentRef-x:LicenseRef-*`)
/// the table does not hold.
fn is_license_ref(id: &str) -> bool {
    let name = id.rsplit(':').next().unwrap_or(id);
    name.get(..11)
        .is_some_and(|head| head.eq_ignore_ascii_case("LicenseRef-"))
        && known(id).is_none()
}

/// The text of an id: the table's, else its own words without the
/// `LicenseRef-` (and a `DocumentRef-x:`) it is written with.
fn id_text(id: &str) -> String {
    if let Some((text, _)) = known(id) {
        return text;
    }
    let name = id.rsplit(':').next().unwrap_or(id);
    let name = match name.get(..11) {
        Some(head) if head.eq_ignore_ascii_case("LicenseRef-") => &name[11..],
        _ => name,
    };
    if name.is_empty() {
        "Custom".to_string()
    } else {
        name.to_string()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Token<'a> {
    Open,
    Close,
    Word(&'a str),
}

/// Words and parentheses. `None` for a character an expression has no use
/// for (anything but ASCII letters, digits and `. - + : _`, spaces and
/// parentheses) or more than [`MAX_TOKENS`] tokens.
fn tokens(text: &str) -> Option<Vec<Token<'_>>> {
    /// Adds a token; whether the bound still holds.
    fn push<'t>(out: &mut Vec<Token<'t>>, token: Token<'t>) -> bool {
        out.push(token);
        out.len() <= MAX_TOKENS
    }
    let mut out = Vec::new();
    let mut start: Option<usize> = None;
    for (at, c) in text.char_indices() {
        let word = c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+' | ':' | '_');
        if word {
            start.get_or_insert(at);
            continue;
        }
        if let Some(from) = start.take() {
            if !push(&mut out, Token::Word(&text[from..at])) {
                return None;
            }
        }
        let token = match c {
            '(' => Token::Open,
            ')' => Token::Close,
            ' ' | '\t' => continue,
            _ => return None,
        };
        if !push(&mut out, token) {
            return None;
        }
    }
    if let Some(from) = start {
        if !push(&mut out, Token::Word(&text[from..])) {
            return None;
        }
    }
    Some(out)
}

fn is_operator(word: &str) -> bool {
    matches!(word, "AND" | "OR" | "WITH")
}

struct Parser<'a> {
    tokens: Vec<Token<'a>>,
    at: usize,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<Token<'a>> {
        self.tokens.get(self.at).copied()
    }

    fn next(&mut self) -> Option<Token<'a>> {
        let token = self.peek();
        self.at += 1;
        token
    }

    fn operator(&mut self, name: &str) -> bool {
        let found = self.peek() == Some(Token::Word(name));
        if found {
            self.at += 1;
        }
        found
    }

    fn or(&mut self, depth: usize) -> Option<Expr<'a>> {
        let mut parts = vec![self.and(depth)?];
        while self.operator("OR") {
            parts.push(self.and(depth)?);
        }
        Some(if parts.len() == 1 {
            parts.remove(0)
        } else {
            Expr::Or(parts)
        })
    }

    fn and(&mut self, depth: usize) -> Option<Expr<'a>> {
        let mut parts = vec![self.with(depth)?];
        while self.operator("AND") {
            parts.push(self.with(depth)?);
        }
        Some(if parts.len() == 1 {
            parts.remove(0)
        } else {
            Expr::And(parts)
        })
    }

    fn with(&mut self, depth: usize) -> Option<Expr<'a>> {
        let atom = self.atom(depth)?;
        if !self.operator("WITH") {
            return Some(atom);
        }
        // Only an id takes an exception, and the exception is an id.
        let Expr::Id(id) = atom else { return None };
        match self.next()? {
            Token::Word(exception) if !is_operator(exception) => Some(Expr::With(id, exception)),
            _ => None,
        }
    }

    fn atom(&mut self, depth: usize) -> Option<Expr<'a>> {
        match self.next()? {
            Token::Open => {
                if depth >= MAX_DEPTH {
                    return None;
                }
                let inner = self.or(depth + 1)?;
                (self.next()? == Token::Close).then_some(inner)
            }
            Token::Word(word) if !is_operator(word) => Some(Expr::Id(word)),
            _ => None,
        }
    }
}

/// The expression `text` spells, or `None` when it is not one.
fn parse(text: &str) -> Option<Expr<'_>> {
    let mut parser = Parser {
        tokens: tokens(text)?,
        at: 0,
    };
    let expr = parser.or(0)?;
    (parser.at == parser.tokens.len()).then_some(expr)
}
