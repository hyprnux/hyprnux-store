//! Text that came out of pacman and is only ever shown.

use std::fmt;

/// Most characters a [`ShownText`] keeps; the rest becomes `…`.
pub const SHOWN_MAX_CHARS: usize = 256;

/// A piece of pacman's output kept for display: a file path, a dependency
/// string with its version bound, a key's user id, an error line.
///
/// It has been through the scanner (no control character, no escape
/// sequence, no direction override) and is capped, but it is **not
/// validated**: there is deliberately no way to turn it into a package name
/// or an argument. What may reach a command line is a
/// [`PackageName`](crate::ident::PackageName), a
/// [`RepoName`](crate::ident::RepoName) or a [`RepoPkg`](crate::ident::RepoPkg).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShownText(String);

impl ShownText {
    pub fn new(text: &str) -> Self {
        let mut chars = text.chars();
        let mut kept: String = chars.by_ref().take(SHOWN_MAX_CHARS).collect();
        if chars.next().is_some() {
            kept.push('\u{2026}');
        }
        Self(kept)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ShownText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_text_is_cut_and_marked() {
        let long = "x".repeat(SHOWN_MAX_CHARS + 10);
        let shown = ShownText::new(&long);
        assert_eq!(shown.as_str().chars().count(), SHOWN_MAX_CHARS + 1);
        assert!(shown.as_str().ends_with('\u{2026}'));
        assert_eq!(ShownText::new("short").as_str(), "short");
        assert_eq!(
            ShownText::new(&"y".repeat(SHOWN_MAX_CHARS)).as_str().len(),
            SHOWN_MAX_CHARS
        );
    }
}
