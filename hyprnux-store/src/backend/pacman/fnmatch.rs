//! The entries of `IgnorePkg` and `IgnoreGroup`, matched as libalpm matches
//! them (`_alpm_fnmatch_patterns` over `fnmatch(3)` with no flag,
//! `lib/libalpm/util.c`).
//!
//! - **The list**: read from its last entry to its first, the first entry
//!   that matches decides, and a leading `!` makes it an exception
//!   (`linux* !linux-firmware`). A leading `\` is dropped, which is how an
//!   entry that really starts with `!` is written. [`deciding_pattern`].
//! - **One entry**: a shell glob over the whole text. `*` takes any run of
//!   characters, a `/` or a leading `.` included (no `FNM_PATHNAME`, no
//!   `FNM_PERIOD`); `?` one character; `[...]` a set with `a-z` ranges, `!` or
//!   `^` to negate, a `]` first as a member and `[:alpha:]` classes; `\` makes
//!   the next character plain. A `[` that never closes is a plain `[`.
//!   Anything this does not know (a class that is not one, a trailing `\`,
//!   the collating `[.x.]` and equivalence `[=x=]` forms) is read as plain
//!   characters, which can only under-report an ignore.
//!
//! Pure and bounded: one backtrack point, so at most the pattern's length
//! times the text's, whatever the stars; no recursion.
//!
//! Two users: the refusal of an ignored install target
//! ([`ignored_targets`](super::questions::ignored_targets)) and the update
//! list (`IgnoreRules` in [`conf`](super::conf)).

/// The entry of `patterns` that makes `text` ignored, libalpm's way
/// (`_alpm_fnmatch_patterns`): from the last entry to the first, the first
/// one that matches decides; it ignores the text unless it is an exception
/// (`!pattern`).
pub fn deciding_pattern<'a>(patterns: &'a [String], text: &str) -> Option<&'a str> {
    for entry in patterns.iter().rev() {
        let (inverted, pattern) = match entry.as_bytes().first() {
            Some(b'!') => (true, &entry[1..]),
            Some(b'\\') => (false, &entry[1..]),
            _ => (false, entry.as_str()),
        };
        if fnmatch(pattern, text) {
            return (!inverted).then_some(entry.as_str());
        }
    }
    None
}

/// POSIX `fnmatch(pattern, text, 0)` for the part that matters here.
/// Linear in the product of the lengths at worst (one backtrack point).
fn fnmatch(pattern: &str, text: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let text: Vec<char> = text.chars().collect();
    let (mut p, mut t) = (0, 0);
    // Where the last `*` was and the text position it currently covers to.
    let mut star: Option<(usize, usize)> = None;
    while t < text.len() {
        let step = match pattern.get(p) {
            Some('*') => {
                star = Some((p, t));
                p += 1;
                continue;
            }
            Some('?') => Some((1, 1)),
            Some('[') => match bracket(&pattern, p, text[t]) {
                Some((true, next)) => Some((next - p, 1)),
                Some((false, _)) => None,
                // No closing `]`: the `[` is an ordinary character.
                None => (text[t] == '[').then_some((1, 1)),
            },
            Some('\\') if p + 1 < pattern.len() => (pattern[p + 1] == text[t]).then_some((2, 1)),
            Some(&c) => (c == text[t]).then_some((1, 1)),
            None => None,
        };
        match step {
            Some((pattern_step, text_step)) => {
                p += pattern_step;
                t += text_step;
            }
            None => match star {
                Some((star_p, star_t)) => {
                    p = star_p + 1;
                    t = star_t + 1;
                    star = Some((star_p, star_t + 1));
                }
                None => return false,
            },
        }
    }
    while pattern.get(p) == Some(&'*') {
        p += 1;
    }
    p == pattern.len()
}

/// A bracket set starting at `pattern[start]` (`[`): whether `c` is in it
/// and the index after the closing `]`. `None` if it never closes.
fn bracket(pattern: &[char], start: usize, c: char) -> Option<(bool, usize)> {
    let mut i = start + 1;
    let negate = matches!(pattern.get(i), Some('!' | '^'));
    if negate {
        i += 1;
    }
    let mut matched = false;
    let mut first = true;
    loop {
        let mut item = *pattern.get(i)?;
        if item == ']' && !first {
            return Some((matched != negate, i + 1));
        }
        first = false;
        if item == '[' && pattern.get(i + 1) == Some(&':') {
            if let Some((in_class, next)) = posix_class(pattern, i, c) {
                matched |= in_class;
                i = next;
                continue;
            }
        }
        if item == '\\' {
            i += 1;
            item = *pattern.get(i)?;
        }
        if pattern.get(i + 1) == Some(&'-') && pattern.get(i + 2).is_some_and(|&end| end != ']') {
            let mut end = pattern[i + 2];
            let mut next = i + 3;
            if end == '\\' {
                end = *pattern.get(i + 3)?;
                next = i + 4;
            }
            matched |= (item..=end).contains(&c);
            i = next;
        } else {
            matched |= item == c;
            i += 1;
        }
    }
}

/// A POSIX class `[:name:]` starting at `pattern[start]` (`[`): whether `c`
/// is in it and the index after its closing `:]`. `None` if it is not a
/// class this knows, in which case the `[` is an ordinary set member.
fn posix_class(pattern: &[char], start: usize, c: char) -> Option<(bool, usize)> {
    let name_start = start + 2;
    let close = pattern[name_start..]
        .windows(2)
        .position(|pair| pair == [':', ']'])?;
    let name: String = pattern[name_start..name_start + close].iter().collect();
    let in_class = match name.as_str() {
        "alnum" => c.is_alphanumeric(),
        "alpha" => c.is_alphabetic(),
        "blank" => c == ' ' || c == '\t',
        "cntrl" => c.is_control(),
        "digit" => c.is_ascii_digit(),
        "graph" => !c.is_whitespace() && !c.is_control(),
        "lower" => c.is_lowercase(),
        "print" => !c.is_control(),
        "punct" => !c.is_alphanumeric() && !c.is_whitespace() && !c.is_control(),
        "space" => c.is_whitespace(),
        "upper" => c.is_uppercase(),
        "xdigit" => c.is_ascii_hexdigit(),
        _ => return None,
    };
    Some((in_class, name_start + close + 2))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn the_glob_follows_fnmatch() {
        for (pattern, text, want) in [
            ("tree", "tree", true),
            ("tree", "trees", false),
            ("linux*", "linux", true),
            ("linux*", "linux-lts-headers", true),
            ("linux*", "xlinux", false),
            ("*", "anything", true),
            ("*-git", "foo-git", true),
            ("*-git", "foo-git2", false),
            ("a*b*c", "aXXbYYc", true),
            ("a*b*c", "aXXbYY", false),
            ("a?c", "abc", true),
            ("a?c", "ac", false),
            ("lib[0-9]", "lib5", true),
            ("lib[0-9]", "libx", false),
            ("lib[!0-9]", "libx", true),
            ("lib[^0-9]", "lib5", false),
            ("[]]", "]", true),
            ("[a-c]x", "bx", true),
            ("\\*", "*", true),
            ("\\*", "a", false),
            ("a[", "a[", true),
            ("[ab", "[ab", true),
            ("", "", true),
            ("", "a", false),
            ("**x", "ax", true),
            ("a*", "", false),
        ] {
            assert_eq!(fnmatch(pattern, text), want, "{pattern:?} vs {text:?}");
        }
    }

    #[test]
    fn posix_classes_are_sets() {
        for (pattern, text, want) in [
            ("[[:alpha:]]", "a", true),
            ("[[:alpha:]]", "5", false),
            ("lib[[:digit:]]", "lib5", true),
            ("lib[[:digit:]]", "libx", false),
            ("lib[![:digit:]]", "libx", true),
            ("[[:upper:]][[:lower:]]", "Ab", true),
            ("[[:upper:]][[:lower:]]", "ab", false),
            ("[[:digit:]a-c]", "b", true),
            ("[[:digit:]a-c]", "7", true),
            ("[[:digit:]a-c]", "z", false),
            ("[[:xdigit:]]", "f", true),
            ("[[:punct:]]", "-", true),
            ("[[:punct:]]", "a", false),
        ] {
            assert_eq!(fnmatch(pattern, text), want, "{pattern:?} vs {text:?}");
        }
    }

    /// `_alpm_fnmatch_patterns`: last entry first, first match decides, `!`
    /// is an exception, a leading backslash is dropped.
    #[test]
    fn the_list_is_read_the_way_libalpm_reads_it() {
        for (patterns, text, want) in [
            (&["linux*", "!linux-firmware"][..], "linux-firmware", None),
            (&["linux*", "!linux-firmware"], "linux-lts", Some("linux*")),
            // Later entries win: the exception comes first and is overruled.
            (
                &["!linux-firmware", "linux*"],
                "linux-firmware",
                Some("linux*"),
            ),
            (&["!x"], "x", None),
            (&["x", "!x"], "x", None),
            (&["!x", "x"], "x", Some("x")),
            // The first backslash is dropped: `\*` is the glob `*`.
            (&["\\*"], "anything", Some("\\*")),
            (&["\\!x"], "!x", Some("\\!x")),
            (&[], "x", None),
            (&["other"], "x", None),
        ] {
            assert_eq!(
                deciding_pattern(&list(patterns), text),
                want,
                "{patterns:?} {text}"
            );
        }
    }

    #[test]
    fn a_hostile_pattern_cannot_stall_it() {
        let pattern = "*a".repeat(200) + "b";
        let text = "a".repeat(5_000);
        assert!(!fnmatch(&pattern, &text));
    }

    #[test]
    fn a_pattern_is_the_whole_text_never_a_part() {
        for (pattern, text, want) in [
            ("linux", "linux-lts", false),
            ("linux-lts", "linux", false),
            ("Linux", "linux", false),
            ("linux", "", false),
            ("*-headers", "linux-lts-headers2", false),
            // A star takes a slash and a leading dot too.
            ("a*b", "a/b", true),
            ("*x", ".x", true),
            ("lib*", "lib.so", true),
            // Characters, not bytes.
            ("caf?-*", "caf\u{e9}-x", true),
            ("caf??", "caf\u{e9}", false),
            // A bracket takes one character, and a slash too.
            ("a[/]b", "a/b", true),
            ("[ab]", "ab", false),
            // Ends of a range count; an upside-down one holds nothing.
            ("[a-c]", "a", true),
            ("[a-c]", "c", true),
            ("[c-a]", "b", false),
            // A `-` first or last is itself.
            ("[-a]", "-", true),
            ("[a-]", "-", true),
            ("[-a]", "b", false),
            // Negation needs a character to take, and `]` first is refused.
            ("[!a]", "", false),
            ("[!]]", "]", false),
            ("[!]]", "a", true),
            // Not first, `!` and `^` are members.
            ("[a!]", "!", true),
            ("[a^]", "^", true),
            // An escape inside a set.
            ("[\\]]", "]", true),
            ("[\\-a]", "-", true),
            ("[\\-a]", "b", false),
            ("a\\?b", "a?b", true),
            ("a\\?b", "axb", false),
        ] {
            assert_eq!(fnmatch(pattern, text), want, "{pattern:?} vs {text:?}");
        }
    }
}
