//! Untrusted text, made safe to show: everything that comes from an AUR
//! recipe or its page (a file, a name, a maintainer, a URL) goes through
//! here before it reaches a widget.
//!
//! iced draws text, never markup, so `<b>`, `&amp;` or `{{name}}` in a
//! recipe already appear as written. What could still mislead a reader is
//! what the eye does not see: a control character, a right-to-left
//! override that reorders the line after it, a zero-width space inside a
//! URL. Those are shown as visible marks instead of being drawn or
//! hidden, so the review shows what the recipe holds, never a prettier
//! thing.

/// A control character as its Unicode « control picture » (U+2400 block):
/// ESC is `␛`, NUL `␀`, DEL `␡`.
fn control_picture(c: char) -> char {
    match c as u32 {
        n @ 0..=0x1f => char::from_u32(0x2400 + n).unwrap_or('\u{fffd}'),
        0x7f => '\u{2421}',
        _ => '\u{fffd}',
    }
}

/// Whether `c` draws nothing, or reorders what is around it: the format
/// characters (zero-width spaces and joiners, bidirectional marks and
/// overrides, the byte order mark, the soft hyphen), the line and
/// paragraph separators, and the C1 controls.
fn is_hidden(c: char) -> bool {
    matches!(
        c as u32,
        0x80..=0x9f
            | 0xad
            | 0x61c
            | 0x180e
            | 0x200b..=0x200f
            | 0x2028..=0x202e
            | 0x2060..=0x206f
            | 0xfeff
            | 0xfff9..=0xfffb
    )
}

fn push_visible(out: &mut String, c: char) {
    if c.is_control() && (c as u32) < 0x80 {
        out.push(control_picture(c));
    } else if is_hidden(c) {
        out.push_str(&format!("<U+{:04X}>", c as u32));
    } else {
        out.push(c);
    }
}

/// `text` for a reader of several lines (a file): line breaks and tabs
/// stay, a lone `\r` and every other control or hidden character is shown
/// as a mark. `\r\n` is one line break.
pub fn block(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\n' | '\t' => out.push(c),
            '\r' if chars.peek() == Some(&'\n') => {}
            _ => push_visible(&mut out, c),
        }
    }
    out
}

/// `text` for one line (a name, a maintainer, a URL): as [`block`], with
/// the line break and the tab marks too, so a value never takes a second
/// line.
pub fn line(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        push_visible(&mut out, c);
    }
    out
}

/// The first `len` characters of a hash: the short form the review shows.
pub fn short(hash: &str, len: usize) -> String {
    line(&hash.chars().take(len).collect::<String>())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markup_and_placeholders_stay_as_written() {
        for text in [
            "<b>bold</b>",
            "&amp; &#x1b;",
            "{{name}} $t(store.title)",
            "[x](y)",
        ] {
            assert_eq!(block(text), text);
            assert_eq!(line(text), text);
        }
    }

    #[test]
    fn control_characters_become_visible_marks() {
        assert_eq!(
            block("a\u{1b}[31mred\u{0}\u{7f}"),
            "a\u{241b}[31mred\u{2400}\u{2421}"
        );
        assert_eq!(block("one\rtwo"), "one\u{240d}two");
        assert_eq!(block("one\r\ntwo\n"), "one\ntwo\n");
        assert_eq!(block("a\tb"), "a\tb");
        assert_eq!(line("a\nb\tc"), "a\u{240a}b\u{2409}c");
    }

    #[test]
    fn hidden_and_reordering_characters_are_named() {
        assert_eq!(line("a\u{202e}b"), "a<U+202E>b");
        assert_eq!(line("exa\u{200b}mple"), "exa<U+200B>mple");
        assert_eq!(line("\u{feff}x\u{85}"), "<U+FEFF>x<U+0085>");
        assert_eq!(block("a\u{2028}b"), "a<U+2028>b");
    }

    #[test]
    fn ordinary_text_in_any_script_is_untouched() {
        let text = "Écrit par Zoë — 日本語 العربية 🙂";
        assert_eq!(block(text), text);
    }

    #[test]
    fn a_short_hash_is_cut_on_characters() {
        assert_eq!(short("0123456789abcdef", 8), "01234567");
        assert_eq!(short("ab", 8), "ab");
        assert_eq!(short("éééé", 2), "éé");
    }
}
