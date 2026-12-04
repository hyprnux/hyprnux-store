//! The Basic/Advanced boundary of the catalogs, as `--check-locales`
//! enforces it (the rules: `docs/ux-disclosure.md`, the words:
//! `docs/copywriting.md`).
//!
//! A key is **Advanced** when one of its segments after `store` is
//! `advanced` (a group: `store.plan.advanced.chosen.key`) or `detail` (the
//! Advanced half of a pair: `store.plan.refused.conflict.detail`, next to
//! its `basic`). Every other key is **Basic**, and a Basic string never uses
//! a word of [`FORBIDDEN`].
//!
//! A word matches whole, ignoring case, in any language. `{{placeholders}}`
//! are left out (a name filled in from data is not wording), and so is the
//! source tag `(pacman)`, the one place Basic may name pacman: "System apps
//! (pacman)". Proper nouns go through untouched as long as the word is not
//! a whole word of them: "PackageKit" and "Flatpak" pass.
//!
//! Apart from that boundary, no string, Basic or Advanced, promises more
//! than a recommendation: « Choix de Hyprnux » is a pick, never a seal, and
//! the words of [`NEVER_IN_V1`] say otherwise. The same whole-word reading
//! applies, so « Signature vérifiée à l’installation » and « Hyprnux ne
//! vérifie pas » pass: only « vérifié par Hyprnux » is a claim. Its denial
//! is not: a phrase right after « non » or "not" ([`NEGATIONS`]) says the
//! opposite, as the AUR's badge does (« Communauté, non vérifiée par
//! Hyprnux »).

use super::catalog::NAMESPACE;

/// A key segment that marks the strings below it Advanced.
pub const ADVANCED_GROUP: &str = "advanced";
/// The Advanced half of a `basic`/`detail` pair.
pub const DETAIL: &str = "detail";

/// The words Basic never uses, with their plural forms (English and
/// French). Each line is `(word, plurals)`; a finding names the word.
pub const FORBIDDEN: &[(&str, &[&str])] = &[
    ("package", &["packages"]),
    ("repository", &["repositories"]),
    ("repo", &["repos"]),
    ("remote", &["remotes"]),
    ("dependency", &["dependencies"]),
    ("shell", &["shells"]),
    ("terminal", &["terminals", "terminaux"]),
    ("sudo", &[]),
    ("pacman", &[]),
    ("keyring", &["keyrings"]),
    ("archlinux", &[]),
    ("paquet", &["paquets"]),
    ("dépôt", &["dépôts"]),
    ("dépendance", &["dépendances"]),
    ("trousseau", &["trousseaux"]),
];

/// The words no string uses, at any level: each claims that Hyprnux
/// checked or vouches for an app, which v1 never does. A line is `(word,
/// other forms)`; a finding names the word.
pub const NEVER_IN_V1: &[(&str, &[&str])] = &[
    ("validé", &["validée", "validés", "validées"]),
    ("validated", &[]),
    ("sceau", &["sceaux"]),
    ("seal", &["seals", "sealed"]),
    ("certifié", &["certifiée", "certifiés", "certifiées"]),
    ("certified", &[]),
    ("approuvé", &["approuvée", "approuvés", "approuvées"]),
    ("approved", &[]),
    ("endorsed", &[]),
];

/// The phrases no string uses, at any level, as whole words in a row: a
/// check of the app by Hyprnux. The first word of each may take any of its
/// forms.
const NEVER_IN_V1_PHRASES: &[(&str, &[&[&str]])] = &[
    (
        "vérifié par hyprnux",
        &[
            &["vérifié", "vérifiée", "vérifiés", "vérifiées"],
            &["par"],
            &["hyprnux"],
        ],
    ),
    (
        "verified by hyprnux",
        &[&["verified"], &["by"], &["hyprnux"]],
    ),
    ("hyprnux verified", &[&["hyprnux"], &["verified"]]),
];

/// The words that, right before a phrase of [`NEVER_IN_V1_PHRASES`], deny
/// it: « non vérifié par Hyprnux », "not verified by Hyprnux".
pub const NEGATIONS: &[&str] = &["non", "not"];

/// The only form in which Basic may name pacman: a source label's tag.
const PACMAN_TAG: &str = "(pacman)";

/// Whether `key`, a logical key (a plural key by its base name), is
/// Advanced.
pub fn is_advanced(key: &str) -> bool {
    let rest = key
        .strip_prefix(NAMESPACE)
        .and_then(|rest| rest.strip_prefix('.'))
        .unwrap_or(key);
    rest.split('.')
        .any(|segment| segment == ADVANCED_GROUP || segment == DETAIL)
}

/// The forbidden words `text` uses, each once, in [`FORBIDDEN`] order.
pub fn forbidden_words(text: &str) -> Vec<&'static str> {
    let lower = without_placeholders(text)
        .to_lowercase()
        .replace(PACMAN_TAG, " ");
    let words = words_of(&lower);
    FORBIDDEN
        .iter()
        .filter(|(word, plurals)| {
            words
                .iter()
                .any(|found| found == word || plurals.contains(found))
        })
        .map(|(word, _)| *word)
        .collect()
}

/// The promises `text` makes, each once: the words of [`NEVER_IN_V1`] in
/// their order, then its phrases.
pub fn promise_words(text: &str) -> Vec<&'static str> {
    let lower = without_placeholders(text).to_lowercase();
    let words = words_of(&lower);
    let found = NEVER_IN_V1.iter().filter(|(word, forms)| {
        words
            .iter()
            .any(|found| found == word || forms.contains(found))
    });
    let phrases = NEVER_IN_V1_PHRASES.iter().filter(|(_, parts)| {
        words.windows(parts.len()).enumerate().any(|(at, run)| {
            let denied = at > 0 && NEGATIONS.contains(&words[at - 1]);
            !denied
                && run
                    .iter()
                    .zip(parts.iter())
                    .all(|(word, forms)| forms.contains(word))
        })
    });
    found
        .map(|(word, _)| *word)
        .chain(phrases.map(|(phrase, _)| *phrase))
        .collect()
}

/// The whole words of `lower`: what is between two characters that are not
/// letters or digits.
fn words_of(lower: &str) -> Vec<&str> {
    lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect()
}

/// `text` with every `{{name}}` blanked out. An unclosed `{{` keeps the
/// rest: the `syntax` rule reports it.
fn without_placeholders(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("{{") {
        let Some(end) = rest[start..].find("}}") else {
            break;
        };
        out.push_str(&rest[..start]);
        out.push(' ');
        rest = &rest[start + end + 2..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_detail_or_advanced_segment_makes_a_key_advanced() {
        for key in [
            "store.plan.refused.conflict.detail",
            "store.plan.advanced.chosen.key",
            "store.plan.keyring.advanced.reason.not_in_repo",
            "store.advanced",
        ] {
            assert!(is_advanced(key), "{key}");
        }
        for key in [
            "store.plan.refused.conflict.basic",
            "store.app.title",
            // A "See details" button is Basic: only the exact segments count.
            "store.review.see_details",
            "store.review.details",
            "store.advancedSearch",
            "store.detailed",
            "store.updates.detail_signal",
        ] {
            assert!(!is_advanced(key), "{key}");
        }
    }

    #[test]
    fn a_forbidden_word_matches_whole_in_any_case() {
        assert_eq!(forbidden_words("Install the PACKAGE"), ["package"]);
        assert_eq!(forbidden_words("Ce Dépôt est loin"), ["dépôt"]);
        assert_eq!(forbidden_words("Open a terminal."), ["terminal"]);
        assert_eq!(forbidden_words("sudo-like"), ["sudo"]);
        assert!(forbidden_words("Install, Remove, Update").is_empty());
    }

    #[test]
    fn plural_forms_match_and_name_their_word() {
        assert_eq!(forbidden_words("3 packages"), ["package"]);
        assert_eq!(forbidden_words("Repositories"), ["repository"]);
        assert_eq!(forbidden_words("des Paquets"), ["paquet"]);
        assert_eq!(forbidden_words("les dépôts"), ["dépôt"]);
        assert_eq!(forbidden_words("deux terminaux"), ["terminal"]);
        assert_eq!(forbidden_words("Shells, repos"), ["repo", "shell"]);
    }

    #[test]
    fn proper_nouns_and_source_names_pass() {
        for text in [
            "PackageKit",
            "Flatpak",
            "Flathub",
            "AUR",
            "Terminology",
            "Shellcheck",
            "sudoers",
            "Hyprnux",
        ] {
            assert!(forbidden_words(text).is_empty(), "{text}");
        }
    }

    #[test]
    fn pacman_passes_only_as_a_source_tag() {
        assert!(forbidden_words("System apps (pacman)").is_empty());
        assert!(forbidden_words("Apps du système (Pacman)").is_empty());
        assert_eq!(forbidden_words("pacman stopped"), ["pacman"]);
        assert_eq!(forbidden_words("pacman (pacman)"), ["pacman"]);
        assert_eq!(forbidden_words("pacman.conf"), ["pacman"]);
    }

    #[test]
    fn a_promise_word_or_phrase_is_found_whole_in_any_case() {
        assert_eq!(promise_words("Validé par Hyprnux"), ["validé"]);
        assert_eq!(promise_words("VALIDATED"), ["validated"]);
        assert_eq!(promise_words("Le sceau de Hyprnux"), ["sceau"]);
        assert_eq!(promise_words("Hyprnux seals"), ["seal"]);
        assert_eq!(promise_words("Apps certifiées"), ["certifié"]);
        assert_eq!(
            promise_words("Approved and endorsed"),
            ["approved", "endorsed"]
        );
        assert_eq!(
            promise_words("App vérifiée par Hyprnux"),
            ["vérifié par hyprnux"]
        );
        assert_eq!(
            promise_words("Verified by Hyprnux."),
            ["verified by hyprnux"]
        );
        assert_eq!(promise_words("Hyprnux-verified"), ["hyprnux verified"]);
    }

    /// The safety line, the denial and the pick itself are not promises.
    #[test]
    fn the_signature_line_the_denial_and_the_pick_pass() {
        for text in [
            "Signature vérifiée à l’installation",
            "Signature checked when installing",
            "Hyprnux ne vérifie pas les applications de la communauté",
            "Hyprnux does not check community apps",
            "Choix de Hyprnux",
            "Hyprnux pick",
            "Une recommandation de l’équipe Hyprnux, rien de plus",
            "A recommendation from the Hyprnux team, nothing more",
            "Sorted by the Hyprnux team",
            "Une valeur valide",
            "Validate",
            "Vérifié",
            "Verified publisher",
            "{{sealed}} by {{approved}}",
        ] {
            assert!(promise_words(text).is_empty(), "{text}");
        }
    }

    /// The AUR's badge denies the check: « non » or "not" right before the
    /// phrase, and nowhere else.
    #[test]
    fn a_denied_phrase_is_not_a_promise() {
        for text in [
            "Communauté, non vérifiée par Hyprnux",
            "Apps de la communauté, non vérifiées par Hyprnux",
            "Community, not verified by Hyprnux",
        ] {
            assert!(promise_words(text).is_empty(), "{text}");
        }
        assert_eq!(
            promise_words("Non signalé, vérifié par Hyprnux"),
            ["vérifié par hyprnux"]
        );
        assert_eq!(
            promise_words("Not this one: verified by Hyprnux"),
            ["verified by hyprnux"]
        );
        // A denied phrase does not excuse a second one that is not.
        assert_eq!(
            promise_words("Non vérifié par Hyprnux, vérifié par Hyprnux"),
            ["vérifié par hyprnux"]
        );
    }

    #[test]
    fn placeholders_are_not_wording() {
        assert!(forbidden_words("{{package}} needs {{dependency}}").is_empty());
        assert!(forbidden_words("from {{repo}}").is_empty());
        assert_eq!(forbidden_words("{{name}} package"), ["package"]);
        // An unclosed `{{` is a syntax error; the words after it still count.
        assert_eq!(forbidden_words("{{oops package"), ["package"]);
    }
}
