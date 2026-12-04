//! The text a search compares: lower case, Latin diacritics folded to
//! ASCII, and the typed text split into terms. No dependency, and nothing
//! here knows iced or a package manager, so the pacman search and the catalog
//! search index (`catalog::search`) share it.

/// Latin letters with a mark (or a ligature) and what they fold to. Lower
/// case only: [`fold`] lowers first.
const FOLDS: &[(char, &str)] = &[
    ('à', "a"),
    ('á', "a"),
    ('â', "a"),
    ('ã', "a"),
    ('ä', "a"),
    ('å', "a"),
    ('ā', "a"),
    ('ă', "a"),
    ('ą', "a"),
    ('æ', "ae"),
    ('ç', "c"),
    ('ć', "c"),
    ('č', "c"),
    ('ď', "d"),
    ('đ', "d"),
    ('è', "e"),
    ('é', "e"),
    ('ê', "e"),
    ('ë', "e"),
    ('ē', "e"),
    ('ė', "e"),
    ('ę', "e"),
    ('ě', "e"),
    ('ğ', "g"),
    ('ì', "i"),
    ('í', "i"),
    ('î', "i"),
    ('ï', "i"),
    ('ī', "i"),
    ('ı', "i"),
    ('ł', "l"),
    ('ñ', "n"),
    ('ń', "n"),
    ('ň', "n"),
    ('ò', "o"),
    ('ó', "o"),
    ('ô', "o"),
    ('õ', "o"),
    ('ö', "o"),
    ('ø', "o"),
    ('ō', "o"),
    ('ő', "o"),
    ('œ', "oe"),
    ('ř', "r"),
    ('ś', "s"),
    ('š', "s"),
    ('ş', "s"),
    ('ß', "ss"),
    ('ť', "t"),
    ('ţ', "t"),
    ('ù', "u"),
    ('ú', "u"),
    ('û', "u"),
    ('ü', "u"),
    ('ū', "u"),
    ('ů', "u"),
    ('ű', "u"),
    ('ý', "y"),
    ('ÿ', "y"),
    ('ź', "z"),
    ('ż', "z"),
    ('ž', "z"),
];

/// `text` in lower case with Latin diacritics folded to ASCII (`Vidéo` is
/// `video`); a combining mark left over from a decomposed letter is dropped,
/// and a typographic apostrophe (`d’image`) is the ASCII one. Anything else
/// is only lowered.
pub fn fold(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_ascii() {
            out.push(c.to_ascii_lowercase());
            continue;
        }
        if matches!(c, '\u{2019}' | '\u{2bc}') {
            out.push('\'');
            continue;
        }
        for lower in c.to_lowercase() {
            if ('\u{300}'..='\u{36f}').contains(&lower) {
                continue;
            }
            match FOLDS.iter().find(|(from, _)| *from == lower) {
                Some((_, to)) => out.push_str(to),
                None => out.push(lower),
            }
        }
    }
    out
}

/// The terms of typed text, folded: its words, split on white space.
pub fn terms(text: &str) -> Vec<String> {
    fold(text).split_whitespace().map(str::to_string).collect()
}

/// `word` without the punctuation at its ends (`firefox,` is `firefox`,
/// `(beta)` is `beta`); inner punctuation stays (`yt-dlp`), and so do the
/// `+` and `#` that end a word with letters (`c++`, `c#`, `notepad++`), or
/// the language would be cut to a letter that starts everything.
pub fn trim_word(word: &str) -> &str {
    let word = word.trim_start_matches(|c: char| !c.is_alphanumeric());
    let Some(last) = word.char_indices().rfind(|(_, c)| c.is_alphanumeric()) else {
        return "";
    };
    let mut end = last.0 + last.1.len_utf8();
    if word[..end].chars().any(char::is_alphabetic) {
        let tail = &word[end..];
        end += tail.len() - tail.trim_start_matches(['+', '#']).len();
    }
    &word[..end]
}

/// The whole words of `text`, folded: split on white space, each one
/// trimmed ([`trim_word`]), the empty ones dropped. What a typed query and a
/// name are compared as.
pub fn tokens(text: &str) -> Vec<String> {
    text.split_whitespace()
        .map(trim_word)
        .filter(|token| !token.is_empty())
        .map(fold)
        .collect()
}

/// The words an index holds for `text`, folded: each whole word
/// ([`tokens`]), then, for one with inner punctuation (`yt-dlp`,
/// `org.mozilla.firefox`) or a `+` or `#` end (`notepad++`), each of its
/// parts, and for a part with case humps
/// (`LibreOffice`, `KeePassXC`), each hump. A word may come more than once.
pub fn words(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for token in text.split_whitespace().map(trim_word) {
        if token.is_empty() {
            continue;
        }
        out.push(fold(token));
        let parts: Vec<&str> = token
            .split(|c: char| !c.is_alphanumeric())
            .filter(|part| !part.is_empty())
            .collect();
        if parts.len() > 1 || parts.first() != Some(&token) {
            out.extend(parts.iter().map(|part| fold(part)));
        }
        for part in parts {
            let humps = humps(part);
            if humps.len() > 1 {
                out.extend(humps.into_iter().map(fold));
            }
        }
    }
    out
}

/// `word` cut before each upper-case letter that follows a lower-case one
/// (`Libre|Office`), or that starts a capitalised word after a run of
/// capitals (`K|Mail`). Digits never cut.
fn humps(word: &str) -> Vec<&str> {
    let chars: Vec<(usize, char)> = word.char_indices().collect();
    let mut parts = Vec::new();
    let mut start = 0;
    for i in 1..chars.len() {
        let (at, c) = chars[i];
        let previous = chars[i - 1].1;
        let next_lower = chars
            .get(i + 1)
            .is_some_and(|(_, next)| next.is_lowercase());
        if c.is_uppercase() && (previous.is_lowercase() || (previous.is_uppercase() && next_lower))
        {
            parts.push(&word[start..at]);
            start = at;
        }
    }
    parts.push(&word[start..]);
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folding_lowers_and_drops_latin_marks() {
        assert_eq!(fold("VLC"), "vlc");
        assert_eq!(fold("Vidéo"), "video");
        assert_eq!(fold("Lecteur VIDÉO à Ça"), "lecteur video a ca");
        assert_eq!(fold("Æther Straße Œuvre"), "aether strasse oeuvre");
        // A decomposed `e` + acute folds like the precomposed letter.
        assert_eq!(fold("Vide\u{301}o"), "video");
        // Other scripts are only lowered.
        assert_eq!(fold("Привет"), "привет");
        assert_eq!(fold("python-3.12_x+y"), "python-3.12_x+y");
    }

    #[test]
    fn terms_are_the_folded_words() {
        assert_eq!(terms("  Video   Player "), ["video", "player"]);
        assert!(terms("   ").is_empty());
    }

    #[test]
    fn typographic_apostrophes_fold_to_the_ascii_one() {
        assert_eq!(fold("Éditeur d’image"), "editeur d'image");
        assert_eq!(fold("d\u{2bc}image"), "d'image");
    }

    #[test]
    fn tokens_are_trimmed_whole_words() {
        assert_eq!(
            tokens(" Firefox, (Beta) yt-dlp … "),
            ["firefox", "beta", "yt-dlp"]
        );
        // Narrow and plain no-break spaces split too (French keywords end
        // with one).
        assert_eq!(
            tokens("dessin\u{202f} peinture\u{a0}"),
            ["dessin", "peinture"]
        );
        assert_eq!(trim_word("--"), "");
    }

    #[test]
    fn a_language_keeps_its_plus_and_hash() {
        assert_eq!(
            tokens("(C++), C#. g++ notepad++"),
            ["c++", "c#", "g++", "notepad++"]
        );
        // Only after letters: a number or a lone sign is trimmed as before.
        assert_eq!(tokens("1+ +x ++ x+y"), ["1", "x", "x+y"]);
        // The index also holds the bare word, so `notepad` still finds
        // Notepad++ as a whole word.
        assert_eq!(words("Notepad++ C#"), ["notepad++", "notepad", "c#", "c"]);
    }

    #[test]
    fn words_add_the_parts_and_the_humps() {
        assert_eq!(words("LibreOffice"), ["libreoffice", "libre", "office"]);
        assert_eq!(words("KeePassXC"), ["keepassxc", "kee", "pass", "xc"]);
        assert_eq!(words("KMail"), ["kmail", "k", "mail"]);
        assert_eq!(
            words("org.mozilla.firefox"),
            ["org.mozilla.firefox", "org", "mozilla", "firefox"]
        );
        assert_eq!(
            words("yt-dlp GNOME 2DGraphics"),
            [
                "yt-dlp",
                "yt",
                "dlp",
                "gnome",
                "2dgraphics",
                "2d",
                "graphics"
            ]
        );
    }
}
