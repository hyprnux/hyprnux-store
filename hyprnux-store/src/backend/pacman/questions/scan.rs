//! The bounded, sanitising line reader every parser starts from.
//!
//! pacman's output is untrusted text: package names and versions come from
//! sync databases, a key's user id from whoever made the key, a file name
//! from a mirror. So no parser sees raw bytes. A stream is cut at
//! [`MAX_STREAM_BYTES`], at [`MAX_LINES`] lines and, per line, at
//! [`MAX_LINE_BYTES`]; invalid UTF-8 becomes U+FFFD; ANSI escape sequences,
//! control characters (NUL included) and text-direction overrides are
//! removed. Every cut and every removal is counted in [`Problems`] instead
//! of being silent, and the download step refuses a transcript that had any
//! (a real run, with colours off, has none).
//!
//! Removing an escape sequence cannot hide a question (the text left is
//! what gets matched), and it cannot fake one that a terminal would not
//! show either: this is a parser input, never displayed raw.

use super::refusal::OutputProblem;

/// Most bytes read from one stream. A full system upgrade of a few thousand
/// packages prints well under a megabyte.
pub const MAX_STREAM_BYTES: usize = 4 * 1024 * 1024;

/// Most lines kept from one stream.
pub const MAX_LINES: usize = 100_000;

/// Most bytes kept from one line. The longest line pacman prints is its
/// `Packages (N)` list: it never wraps it on a pipe (`getcols` is 0 when
/// stdout is not a terminal), so a full system upgrade lists every package
/// on one line, some 26 bytes each (735 upgrades made 19,424 bytes). This holds about 40,000, more than the repositories have. A
/// longer line is cut, so its end, where a prompt would be, is lost and the
/// cut is reported.
pub const MAX_LINE_BYTES: usize = 1024 * 1024;

/// What the scanner had to do to a stream.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Problems {
    /// The stream was longer than [`MAX_STREAM_BYTES`].
    pub too_many_bytes: bool,
    /// The stream had more than [`MAX_LINES`] lines.
    pub too_many_lines: bool,
    /// Lines cut at [`MAX_LINE_BYTES`].
    pub long_lines: usize,
    /// Lines in which something was removed or replaced (escape sequences,
    /// control characters, direction overrides, invalid UTF-8).
    pub sanitized_lines: usize,
}

impl Problems {
    /// The most serious one, if any.
    pub fn first(&self) -> Option<OutputProblem> {
        if self.too_many_bytes {
            Some(OutputProblem::TooManyBytes)
        } else if self.too_many_lines {
            Some(OutputProblem::TooManyLines)
        } else if self.long_lines > 0 {
            Some(OutputProblem::LongLine)
        } else if self.sanitized_lines > 0 {
            Some(OutputProblem::ControlBytes)
        } else {
            None
        }
    }
}

/// One stream as clean lines (no `\n`; trailing spaces kept, a prompt ends
/// with one).
#[derive(Debug, Default)]
pub struct Scan {
    pub lines: Vec<String>,
    pub problems: Problems,
}

/// Reads one captured stream. Never panics, whatever the bytes.
pub fn scan(raw: &[u8]) -> Scan {
    let mut problems = Problems::default();
    let bytes = if raw.len() > MAX_STREAM_BYTES {
        problems.too_many_bytes = true;
        &raw[..MAX_STREAM_BYTES]
    } else {
        raw
    };
    let mut lines = Vec::new();
    let mut pieces = bytes.split(|&byte| byte == b'\n').peekable();
    while let Some(piece) = pieces.next() {
        // Text that ends with a newline leaves an empty last piece.
        if piece.is_empty() && pieces.peek().is_none() {
            break;
        }
        if lines.len() >= MAX_LINES {
            problems.too_many_lines = true;
            break;
        }
        let piece = if piece.len() > MAX_LINE_BYTES {
            problems.long_lines += 1;
            &piece[..MAX_LINE_BYTES]
        } else {
            piece
        };
        let (line, changed) = sanitize(piece);
        if changed {
            problems.sanitized_lines += 1;
        }
        lines.push(line);
    }
    Scan { lines, problems }
}

/// One line as text without escapes or control characters, and whether
/// anything had to be removed or replaced. A tab is a plain space and does
/// not count.
fn sanitize(bytes: &[u8]) -> (String, bool) {
    let text = String::from_utf8_lossy(bytes);
    let mut changed = matches!(text, std::borrow::Cow::Owned(_));
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            changed = true;
            skip_escape(&mut chars);
        } else if c == '\t' {
            out.push(' ');
        } else if is_unwelcome(c) {
            changed = true;
        } else {
            out.push(c);
        }
    }
    (out, changed)
}

/// Control characters (C0, DEL, C1) and the characters that reorder or hide
/// text on screen.
fn is_unwelcome(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}'
        )
}

/// Consumes the rest of an escape sequence whose ESC was just read: CSI
/// (`ESC [ ... final`), OSC (`ESC ] ... BEL` or `ESC \`), or ESC and one
/// more character.
fn skip_escape(chars: &mut std::str::Chars<'_>) {
    match chars.next() {
        Some('[') => {
            for c in chars.by_ref() {
                if ('@'..='~').contains(&c) {
                    break;
                }
            }
        }
        Some(']') => {
            while let Some(c) = chars.next() {
                if c == '\u{7}' {
                    break;
                }
                if c == '\u{1b}' {
                    chars.next();
                    break;
                }
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_are_split_and_a_final_newline_adds_none() {
        assert_eq!(scan(b"a\nb\n").lines, ["a", "b"]);
        assert_eq!(scan(b"a\nb").lines, ["a", "b"]);
        assert_eq!(scan(b"a\n\nb\n").lines, ["a", "", "b"]);
        assert!(scan(b"").lines.is_empty());
        assert_eq!(scan(b"\n").lines, [""]);
        // The trailing space of a prompt survives.
        assert_eq!(scan(b":: Proceed? [Y/n] \n").lines, [":: Proceed? [Y/n] "]);
        assert_eq!(scan(b"a\n").problems, Problems::default());
    }

    #[test]
    fn escapes_controls_and_overrides_are_removed_and_counted() {
        let scanned = scan(b"\x1b[1;31mred\x1b[0m\nnul\0here\n\x1b]0;title\x07ok\nbell\x07\n");
        assert_eq!(scanned.lines, ["red", "nulhere", "ok", "bell"]);
        assert_eq!(scanned.problems.sanitized_lines, 4);
        assert_eq!(scanned.problems.first(), Some(OutputProblem::ControlBytes));

        let scanned = scan("abc\u{202e}def\n".as_bytes());
        assert_eq!(scanned.lines, ["abcdef"]);
        assert_eq!(scanned.problems.sanitized_lines, 1);

        let scanned = scan(b"bad \xff\xfe bytes\n");
        assert_eq!(scanned.lines, ["bad \u{fffd}\u{fffd} bytes"]);
        assert_eq!(scanned.problems.sanitized_lines, 1);

        // A tab is a space and is not a problem; a lone ESC at the end of
        // the line does not panic.
        let scanned = scan(b"a\tb\n\x1b");
        assert_eq!(scanned.lines, ["a b", ""]);
        assert_eq!(scanned.problems.sanitized_lines, 1);
    }

    /// Each range of `is_unwelcome`, at both ends, is dropped and counted;
    /// the characters beside the ranges are kept.
    #[test]
    fn every_unwelcome_range_is_dropped_at_both_ends() {
        let dropped = [
            '\u{1}', '\u{1f}', '\u{7f}', '\u{80}', '\u{9f}', '\u{61c}', '\u{200e}', '\u{200f}',
            '\u{202a}', '\u{202e}', '\u{2066}', '\u{2069}', '\u{feff}',
        ];
        for c in dropped {
            let scanned = scan(format!("a{c}b\n").as_bytes());
            assert_eq!(scanned.lines, ["ab"], "{:x}", c as u32);
            assert_eq!(scanned.problems.sanitized_lines, 1, "{:x}", c as u32);
        }
        for c in [
            '\u{a0}', '\u{a1}', '\u{e9}', '\u{61b}', '\u{61d}', '\u{2029}', '\u{202f}', '\u{2065}',
            '\u{206a}', '\u{fffd}',
        ] {
            let line = format!("a{c}b");
            let scanned = scan(format!("{line}\n").as_bytes());
            assert_eq!(scanned.lines, [line], "{:x}", c as u32);
            assert_eq!(scanned.problems, Problems::default(), "{:x}", c as u32);
        }
    }

    /// An OSC sequence ends at BEL or at `ESC \`; what follows is kept.
    #[test]
    fn an_osc_sequence_ends_at_bel_or_string_terminator() {
        assert_eq!(scan(b"\x1b]0;title\x1b\\kept\n").lines, ["kept"]);
        assert_eq!(scan(b"\x1b]0;title\x07kept\n").lines, ["kept"]);
        // An unterminated one swallows the rest of its line only.
        assert_eq!(scan(b"\x1b]0;title\nnext\n").lines, ["", "next"]);
    }

    #[test]
    fn a_long_line_is_cut_and_counted() {
        let mut raw = vec![b'a'; MAX_LINE_BYTES + 500];
        raw.push(b'\n');
        raw.extend_from_slice(b"short\n");
        let scanned = scan(&raw);
        assert_eq!(scanned.lines.len(), 2);
        assert_eq!(scanned.lines[0].len(), MAX_LINE_BYTES);
        assert_eq!(scanned.problems.long_lines, 1);
        assert_eq!(scanned.problems.first(), Some(OutputProblem::LongLine));
    }

    #[test]
    fn a_stream_is_bounded_in_bytes_and_in_lines() {
        let raw = vec![b'x'; MAX_STREAM_BYTES + 1];
        let scanned = scan(&raw);
        assert!(scanned.problems.too_many_bytes);
        // One line, itself cut.
        assert_eq!(scanned.lines.len(), 1);
        assert_eq!(scanned.problems.first(), Some(OutputProblem::TooManyBytes));

        let raw = b"\n".repeat(1_000_000);
        let scanned = scan(&raw);
        assert!(scanned.problems.too_many_lines);
        assert_eq!(scanned.lines.len(), MAX_LINES);
        assert_eq!(scanned.problems.first(), Some(OutputProblem::TooManyLines));
    }

    #[test]
    fn a_cut_in_the_middle_of_a_character_does_not_panic() {
        let mut raw = Vec::new();
        while raw.len() < MAX_LINE_BYTES + 3 {
            raw.extend_from_slice("\u{e9}".as_bytes());
        }
        let scanned = scan(&raw);
        assert_eq!(scanned.problems.long_lines, 1);
        assert!(scanned.lines[0].starts_with('\u{e9}'));
    }
}
