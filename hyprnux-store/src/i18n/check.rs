//! `--check-locales`: whether the catalogs are consistent, without opening a
//! window. The same check runs as a unit test, so `cargo test` fails on a
//! catalog the flag would refuse.
//!
//! What is checked: the compiled-in `en` and `fr`, plus every other
//! `<tag>.json` of the folders the store reads at run time
//! ([`catalog::tier_dirs`]: this package's `locales/` in a source checkout,
//! the system folder, the user folder), so an installed binary can check a
//! language pack. The first folder that has a language wins, as it does at
//! run time. The system and user folders also hold other apps' strings, so
//! only the `store.*` keys of their files are checked, and a file with none
//! is not listed. This package's own `locales/` is held to the whole rule set.
//!
//! The rules every Hyprnux app's catalogs pass come from the shared crate
//! (`hyprnux_i18n::check`), reported at the file they concern:
//! `invalid-catalog`, `missing-key` (also: no `en` catalog at all),
//! `missing-plural` (every CLDR form of the language), `placeholder`,
//! `nesting` (a `$t()` that resolves nowhere, loops, or expands past the
//! size budget), `duplicate-key`, and the warnings `extra-key`,
//! `shadowed-key` and `legacy-plural`. The store adds its own, reported
//! under the language:
//!
//! | Code | Meaning |
//! |------|---------|
//! | `duplicate-language` | Two files for one language (`pt_BR.json` and `pt-BR.json`) |
//! | `foreign-namespace` | A key outside `store.*` |
//! | `empty-value` | A blank string |
//! | `syntax` | `$t()` nesting, a `{{x, format}}`, or an unclosed `{{`: the store's catalogs use none |
//! | `typography` | A straight apostrophe `'` instead of `’` |
//! | `plural-mismatch` | A key both plain and plural in one catalog, or plural in a language but plain in `en` |
//! | `unknown-key` | A key the code uses that `en` lacks |
//! | `unused-key` | A key `en` has that no code uses |
//! | `basic-word` | A Basic string that uses a word Basic never uses ([`wording`]) |
//! | `promise-word` | A string, Basic or Advanced, that says Hyprnux validated, sealed or certified an app ([`wording::NEVER_IN_V1`]) |
//! | `invalid-manifest` | A Settings page of the store that is not a JSON object |
//!
//! and one warning: `unused-plural-form`, a form the language never
//! selects. `long-text`, a Basic string over 12 words (`MAX_WORDS`), is an
//! error, except for the keys of [`LONG_TEXT_EXCEPTIONS`] (15 words at most).
//!
//! The store's Settings catalogs (`settings.d/hyprnux-store/locales/`, see
//! [`settings_pages`]) get three rules, `basic-word`, `promise-word` and `long-text`
//! (an error there, at every level), reported under the language `settings/<tag>`:
//! they are Settings' own files (`$t()` nesting is Settings' syntax, the keys are
//! not the code's), and a string there is Advanced when its manifest section or
//! control says `"advanced": true`, Basic otherwise.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use hyprnux_i18n::check::{self as shared, CatalogRules, Form};
use hyprnux_i18n::locale::parse_tag;
use hyprnux_i18n::plural::plural_categories;
use hyprnux_i18n::Catalog;
use serde_json::Value;

use super::catalog::{self, NAMESPACE};
use super::keys;
use super::language::Scope;
use super::settings_pages::{self, Classified};
use super::wording;

/// The source language, every other is checked against.
const ENGLISH: &str = "en";

/// A catalog file to check.
pub struct File {
    /// Where it came from, for the report.
    pub source: String,
    /// Its language tag, canonical.
    pub tag: String,
    pub text: String,
    /// Check the `store.*` keys only: the file is shared with other apps.
    pub store_only: bool,
}

/// One finding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Issue {
    pub code: &'static str,
    /// Where it is: the language for the store's own rules, the file (or
    /// `<tag> catalogs`) for the shared ones, `-` for the whole set.
    pub location: String,
    pub message: String,
}

#[derive(Debug, Default)]
pub struct Report {
    /// `(tag, number of keys)` for every catalog that parsed.
    pub languages: Vec<(String, usize)>,
    pub errors: Vec<Issue>,
    pub warnings: Vec<Issue>,
}

impl Report {
    pub fn is_ok(&self) -> bool {
        self.errors.is_empty()
    }

    /// The report as printed by `--check-locales`.
    pub fn render(&self) -> String {
        let mut out = String::new();
        let counts: Vec<String> = self
            .languages
            .iter()
            .map(|(tag, keys)| format!("{tag} ({keys} keys)"))
            .collect();
        let _ = writeln!(out, "locales: {}", counts.join(", "));
        for (label, issues) in [("error", &self.errors), ("warning", &self.warnings)] {
            for issue in issues {
                let _ = writeln!(
                    out,
                    "{label} [{}] {}: {}",
                    issue.code, issue.location, issue.message
                );
            }
        }
        if self.is_ok() {
            let _ = writeln!(out, "ok (warnings: {})", self.warnings.len());
        } else {
            let _ = writeln!(
                out,
                "errors: {}, warnings: {}",
                self.errors.len(),
                self.warnings.len()
            );
        }
        out
    }

    /// Adds what `other` found.
    fn merge(&mut self, other: Report) {
        self.languages.extend(other.languages);
        self.errors.extend(other.errors);
        self.warnings.extend(other.warnings);
    }

    fn error(&mut self, code: &'static str, location: &str, message: impl Into<String>) {
        self.errors.push(Issue {
            code,
            location: location.to_string(),
            message: message.into(),
        });
    }

    fn warning(&mut self, code: &'static str, location: &str, message: impl Into<String>) {
        self.warnings.push(Issue {
            code,
            location: location.to_string(),
            message: message.into(),
        });
    }
}

/// The logical key of a catalog key: `store.apps` for `store.apps_one`.
fn base_of(key: &str) -> &str {
    match shared::split_plural(key) {
        Some((base, Form::Cardinal, _)) => base,
        _ => key,
    }
}

/// The `{{names}}` of a string, or why the store's catalogs refuse it.
///
/// This is a second reading of the `{{…}}` grammar, next to the crate's
/// run-time one (`tokens`, which is private to the crate: only the names
/// are public, as `hyprnux_i18n::check::placeholders`, with no format and
/// no way to tell a malformed placeholder from text). It exists because
/// the run-time rule is lenient on purpose: it shows a `{{x, number}}`
/// formatted, and leaves an unclosed `{{`, a stray `}}`, a `{{}}` or a
/// `{{a b}}` as plain text, which is what a user would see as a typo.
/// The store's catalogs use none of that, so this refuses every form the
/// run time would read differently from a plain `{{name}}`: a format, a
/// `$t(` nesting (even one that would resolve), an unclosed `{{`, a `}}`
/// without its `{{`, a blank or spaced name. Whatever it accepts the run
/// time reads the same way: the test `accepted_placeholders_are_the_ones_the_run_time_fills`
/// holds the names to the crate's own and checks each one is filled.
fn placeholders(value: &str) -> Result<BTreeSet<String>, String> {
    if value.contains("$t(") {
        return Err("$t() nesting is not supported".to_string());
    }
    let mut names = BTreeSet::new();
    let mut rest = value;
    while let Some(start) = rest.find("{{") {
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else {
            return Err("an unclosed {{".to_string());
        };
        let name = after[..end].trim();
        if name.contains(',') {
            return Err(format!(
                "{{{{{name}}}}} is not a plain placeholder (formats are not supported)"
            ));
        }
        if name.is_empty() || name.contains(char::is_whitespace) {
            return Err(format!(
                "{{{{{name}}}}} is not a plain placeholder (a blank or spaced name)"
            ));
        }
        names.insert(name.to_string());
        rest = &after[end + 2..];
    }
    if rest.contains("}}") {
        return Err("a }} without its {{".to_string());
    }
    Ok(names)
}

/// Checks `files` against `en`, and `en` against `used` (the keys the code
/// asks for): the shared rules, then the store's own.
pub fn check(files: &[File], used: &[&str]) -> Report {
    let mut report = Report::default();
    let mut catalog = Catalog::default();
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    for file in files {
        if !seen.insert(&file.tag) {
            report.error(
                "duplicate-language",
                &file.tag,
                format!(
                    "{} defines a language another file already has",
                    file.source
                ),
            );
            continue;
        }
        let text = match file.store_only.then(|| catalog::store_entries(&file.text)) {
            // Another app's strings.
            Some(Some(entries)) if entries.is_empty() => continue,
            Some(Some(entries)) => Value::Object(entries).to_string(),
            // Not even an object: the shared rules say what is wrong.
            Some(None) | None => file.text.clone(),
        };
        catalog.add_json(file.source.clone(), &file.tag, &text, !file.store_only);
    }
    for file in catalog.files() {
        let keys = catalog.table(&file.locale).map_or(0, |table| table.len());
        report.languages.push((file.locale.clone(), keys));
    }

    let counted = counted_keys(&catalog);
    let show_path = |path: &Path| path.display().to_string();
    let rules = CatalogRules {
        counted_keys: &counted,
        reserved: None,
        show_path: &show_path,
    };
    for issue in shared::check_catalog(&catalog, &rules) {
        let code = issue.kind.slug();
        if issue.kind.is_error() {
            report.error(code, &issue.location, issue.message);
        } else {
            report.warning(code, &issue.location, issue.message);
        }
    }

    let Some(english) = catalog.table(ENGLISH) else {
        return report; // the shared rules said so
    };
    let english: BTreeMap<&str, &str> = english
        .iter()
        .map(|(key, entry)| (key.as_str(), entry.value.as_str()))
        .collect();
    for file in catalog.files() {
        let Some(table) = catalog.table(&file.locale) else {
            continue;
        };
        let table: BTreeMap<&str, &str> = table
            .iter()
            .map(|(key, entry)| (key.as_str(), entry.value.as_str()))
            .collect();
        check_values(&mut report, &file.locale, &table);
        check_plurals(&mut report, &file.locale, &table, &english);
    }
    check_usage(&mut report, &english, used);
    report
}

/// The bases with a plural form in any catalog: looked up with a count, so
/// a lone `K_one` still needs every form of its language.
fn counted_keys(catalog: &Catalog) -> BTreeSet<String> {
    catalog
        .locales()
        .into_iter()
        .filter_map(|locale| catalog.table(locale))
        .flat_map(|table| table.keys())
        .filter_map(|key| match shared::split_plural(key) {
            Some((base, Form::Cardinal, _)) => Some(base.to_string()),
            _ => None,
        })
        .collect()
}

/// Per-string rules: namespace, blank, syntax, typography, Basic wording
/// and length.
fn check_values(report: &mut Report, tag: &str, table: &BTreeMap<&str, &str>) {
    let prefix = format!("{NAMESPACE}.");
    for (key, value) in table {
        if !key.starts_with(&prefix) {
            report.error(
                "foreign-namespace",
                tag,
                format!("{key} is outside {NAMESPACE}.*"),
            );
        }
        if value.trim().is_empty() {
            report.error("empty-value", tag, *key);
        }
        if let Err(why) = placeholders(value) {
            report.error("syntax", tag, format!("{key}: {why}"));
        }
        if value.contains('\'') {
            report.error(
                "typography",
                tag,
                format!("{key} has a straight apostrophe, write ’ (U+2019)"),
            );
        }
        promises(report, tag, key, value);
        if !wording::is_advanced(base_of(key)) {
            for word in wording::forbidden_words(value) {
                report.error(
                    "basic-word",
                    tag,
                    format!(
                        "{key} says “{word}”: plain words in Basic, or move it under an Advanced key"
                    ),
                );
            }
            let words = word_count(value);
            let cap = if long_text_reason(base_of(key)).is_some() {
                MAX_WORDS_EXCEPTION
            } else {
                MAX_WORDS
            };
            if words > cap {
                report.error(
                    "long-text",
                    tag,
                    format!(
                        "{key} has {words} words: {cap} at most in Basic; \
                         the facts belong under an Advanced key"
                    ),
                );
            }
        }
    }
}

/// `promise-word`: what `value` claims that v1 never does, at any level.
fn promises(report: &mut Report, tag: &str, key: &str, value: &str) {
    for word in wording::promise_words(value) {
        report.error(
            "promise-word",
            tag,
            format!("{key} says “{word}”: Hyprnux recommends apps, it never vouches for one"),
        );
    }
}

/// The most words a string may hold: a text under a button, a setting or
/// in a dialog is about 10 words by the project's rule (users never read more),
/// and 12 is the hard cap. Every Settings string over it is refused; the
/// app's own Basic strings are warned until the remaining long ones are
/// shortened, then it becomes an error for them too.
const MAX_WORDS: usize = 12;

/// The cap of the strings of [`LONG_TEXT_EXCEPTIONS`], in every language.
const MAX_WORDS_EXCEPTION: usize = 15;

/// The Basic strings of the app that keep a fact a novice must read before
/// saying yes, so they may hold up to [`MAX_WORDS_EXCEPTION`] words:
/// `(logical key, why)`. The logical key is [`base_of`] the catalog key, so a
/// plural form matches its base. Adding one needs a maintainer's agreement; the test
/// `every_long_text_exception_is_still_needed` drops a key that no longer
/// goes over [`MAX_WORDS`] or no longer exists.
const LONG_TEXT_EXCEPTIONS: &[(&str, &str)] = &[
    (
        "store.aur.review.password",
        "other community apps may install without a new password for a few minutes",
    ),
    (
        "store.aur.flow.warning.basic",
        "community app, not checked by Hyprnux, at your own risk, controls the whole computer",
    ),
    (
        "store.aur.confirm.local.warning",
        "same consent sentence as the flow warning",
    ),
    (
        "store.aur.confirm.build.binary_unchecked",
        "names the unchecked download and both ways out",
    ),
    (
        "store.switch.body_community",
        "files kept, a failed install leaves the app removed, password asked several times",
    ),
    (
        "store.switch.body_official",
        "same three facts as the community switch",
    ),
];

/// Why `key` (a logical key) may exceed [`MAX_WORDS`], if it may.
fn long_text_reason(key: &str) -> Option<&'static str> {
    LONG_TEXT_EXCEPTIONS
        .iter()
        .find(|(listed, _)| *listed == key)
        .map(|(_, reason)| *reason)
}

/// The words of `value`: whitespace-separated tokens with a letter or a
/// digit in them, so a lone “:”, “—” or “…” (French spaces its colons) is
/// not one.
fn word_count(value: &str) -> usize {
    value
        .split_whitespace()
        .filter(|token| token.chars().any(char::is_alphanumeric))
        .count()
}

/// `long-text`: `value` has more than [`MAX_WORDS`] words.
fn long_text(report: &mut Report, tag: &str, key: &str, value: &str) {
    let words = word_count(value);
    if words > MAX_WORDS {
        report.error(
            "long-text",
            tag,
            format!(
                "{key} has {words} words: {MAX_WORDS} at most; \
                 the detail belongs in a page, not in the help text"
            ),
        );
    }
}

/// A key is plain or plural, in one catalog and against `en` (the shared
/// rules catch a plural `en` key that a language has plain), and every
/// form a catalog defines is one its language selects.
fn check_plurals(
    report: &mut Report,
    tag: &str,
    table: &BTreeMap<&str, &str>,
    english: &BTreeMap<&str, &str>,
) {
    let selected = parse_tag(tag).map(|locale| plural_categories(&locale, false));
    let mut bases: BTreeSet<&str> = BTreeSet::new();
    for key in table.keys() {
        let Some((base, Form::Cardinal, category)) = shared::split_plural(key) else {
            continue;
        };
        bases.insert(base);
        let never = selected
            .as_ref()
            .is_some_and(|selected| !selected.contains(&category));
        if category != "zero" && never {
            report.warning(
                "unused-plural-form",
                tag,
                format!("{key} is never selected in {tag}"),
            );
        }
    }
    for base in bases {
        if table.contains_key(base) {
            report.error(
                "plural-mismatch",
                tag,
                format!("{base} is defined both plain and with plural forms"),
            );
        } else if tag != ENGLISH
            && english.contains_key(base)
            && !english.keys().any(|key| {
                matches!(shared::split_plural(key), Some((b, Form::Cardinal, _)) if b == base)
            })
        {
            report.error(
                "plural-mismatch",
                tag,
                format!("{base} is plural in {tag} but plain in en"),
            );
        }
    }
}

/// `en` and the code agree on the list of keys.
fn check_usage(report: &mut Report, english: &BTreeMap<&str, &str>, used: &[&str]) {
    let defined: BTreeSet<&str> = english.keys().map(|key| base_of(key)).collect();
    for key in used {
        if !defined.contains(key) {
            report.error(
                "unknown-key",
                ENGLISH,
                format!("{key} is used by the code but not in en"),
            );
        }
    }
    for key in defined {
        if !used.contains(&key) {
            report.error(
                "unused-key",
                ENGLISH,
                format!("{key} is in en but no code uses it"),
            );
        }
    }
}

/// The catalogs of the store: the compiled-in `en` and `fr`, plus every
/// other language file of `dirs` (most specific folder first; a language
/// found in an earlier folder hides the later ones, like at run time).
///
/// The second list holds the files that cannot even be read, as
/// `(source, why)`.
pub fn package_files(dirs: &[PathBuf]) -> (Vec<File>, Vec<(String, String)>) {
    let mut files: Vec<File> = catalog::BUILTIN
        .iter()
        .map(|(tag, text)| File {
            source: catalog::builtin_source(tag),
            tag: tag.to_string(),
            text: text.to_string(),
            store_only: false,
        })
        .collect();
    let mut unreadable = Vec::new();
    let dev = catalog::dev_path();
    let mut claimed: BTreeSet<String> = catalog::BUILTIN
        .iter()
        .map(|(tag, _)| tag.to_string())
        .collect();
    for dir in dirs {
        let is_dev = dev.as_ref() == Some(dir);
        let mut found_here = Vec::new();
        for (tag, path) in catalog::language_files(dir) {
            if claimed.contains(&tag) {
                continue;
            }
            found_here.push(tag.clone());
            match std::fs::read_to_string(&path) {
                Ok(text) => files.push(File {
                    source: path.display().to_string(),
                    tag,
                    text,
                    store_only: !is_dev,
                }),
                Err(why) => unreadable.push((path.display().to_string(), why.to_string())),
            }
        }
        claimed.extend(found_here);
        // In this package's own folder, a file whose name is not a language
        // tag is not listed above: say so instead of ignoring it.
        if is_dev {
            unreadable.extend(misnamed_files(dir));
        }
    }
    (files, unreadable)
}

/// The `.json` files of `dir` whose name is not a language tag.
fn misnamed_files(dir: &Path) -> Vec<(String, String)> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            let is_json = path.extension().and_then(|e| e.to_str()) == Some("json");
            let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
            is_json && parse_tag(stem).is_none()
        })
        .map(|path| {
            (
                path.display().to_string(),
                "the name is not a language tag".to_string(),
            )
        })
        .collect()
}

/// The full check of the catalogs of `dirs` against the keys in
/// [`keys::ALL`].
pub fn check_dirs(dirs: &[PathBuf]) -> Report {
    let (files, unreadable) = package_files(dirs);
    let used: Vec<&str> = keys::ALL.iter().map(|key| key.path()).collect();
    let mut report = check(&files, &used);
    for (source, why) in unreadable {
        report.error("invalid-catalog", "-", format!("{source}: {why}"));
    }
    report
}

/// The Basic wording of the store's Settings catalogs: the pages folder
/// `dir` (its manifests say which strings are Advanced, its `locales/`
/// holds the catalogs).
pub fn check_settings(dir: &Path) -> Report {
    let mut report = Report::default();
    let mut classified = Classified::default();
    for path in settings_pages::manifest_files(dir) {
        let shown = path.display();
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                if let Err(why) = classified.add_manifest(&text) {
                    report.error("invalid-manifest", "-", format!("{shown}: {why}"));
                }
            }
            Err(why) => report.error("invalid-manifest", "-", format!("{shown}: {why}")),
        }
    }
    for (tag, path) in settings_pages::catalog_files(dir) {
        let language = format!("settings/{tag}");
        let source = path.display().to_string();
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(why) => {
                report.error("invalid-catalog", &language, format!("{source}: {why}"));
                continue;
            }
        };
        let mut catalog = Catalog::default();
        catalog.add_json(source, &tag, &text, false);
        for problem in catalog.problems() {
            report.error(
                "invalid-catalog",
                &language,
                format!("{}: {}", problem.source, problem.message),
            );
        }
        let Some(table) = catalog.table(&tag) else {
            continue;
        };
        report.languages.push((language.clone(), table.len()));
        let table: BTreeMap<&str, &str> = table
            .iter()
            .map(|(key, entry)| (key.as_str(), entry.value.as_str()))
            .collect();
        for (key, value) in table {
            promises(
                &mut report,
                &language,
                key,
                &settings_pages::without_nesting(value),
            );
            long_text(
                &mut report,
                &language,
                key,
                &settings_pages::without_nesting(value),
            );
            if classified.is_advanced(base_of(key)) {
                continue;
            }
            for word in wording::forbidden_words(&settings_pages::without_nesting(value)) {
                report.error(
                    "basic-word",
                    &language,
                    format!(
                        "{key} says “{word}”: plain words, or mark its section or control \
                         \"advanced\": true in the page"
                    ),
                );
            }
        }
    }
    report
}

/// The full check of the store as this process may read it ([`Scope`]):
/// the compiled-in catalogs and the folders of [`catalog::tier_dirs`], then
/// the Settings catalogs of its pages.
pub fn check_package() -> Report {
    let scope = Scope::of_process();
    let mut report = check_dirs(&catalog::tier_dirs(&scope));
    if let Some(dir) = settings_pages::pages_dir(&scope) {
        report.merge(check_settings(&dir));
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(tag: &str, text: &str) -> File {
        File {
            source: format!("{tag}.json"),
            tag: tag.to_string(),
            text: text.to_string(),
            store_only: false,
        }
    }

    /// A file shared with other apps, as the system and user folders hold.
    fn shared_file(tag: &str, text: &str) -> File {
        File {
            store_only: true,
            ..file(tag, text)
        }
    }

    /// The checkout's own `locales/` only: a test must not depend on the
    /// language packs installed on the machine it runs on.
    fn checkout() -> Vec<PathBuf> {
        catalog::dev_dir(&Scope::test_user()).into_iter().collect()
    }

    fn fixtures() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/locales")
    }

    /// A valid pair, to break one thing at a time.
    const EN: &str = r#"{"store": {"title": "Store", "apps_one": "{{count}} app", "apps_other": "{{count}} apps", "hello": "Hello {{name}}"}}"#;
    const FR: &str = r#"{"store": {"title": "Boutique", "apps_one": "{{count}} app", "apps_many": "{{count}} d’apps", "apps_other": "{{count}} apps", "hello": "Bonjour {{name}}"}}"#;
    const USED: &[&str] = &["store.title", "store.apps", "store.hello"];

    fn codes(report: &Report) -> Vec<&'static str> {
        report.errors.iter().map(|issue| issue.code).collect()
    }

    fn run(files: &[File]) -> Report {
        check(files, USED)
    }

    #[test]
    fn the_package_catalogs_are_consistent() {
        let report = check_dirs(&checkout());
        assert!(report.is_ok(), "\n{}", report.render());
        assert!(
            report
                .warnings
                .iter()
                .all(|issue| issue.code == "unused-plural-form"),
            "\n{}",
            report.render()
        );
        let tags: Vec<&str> = report
            .languages
            .iter()
            .map(|(tag, _)| tag.as_str())
            .collect();
        assert!(tags.contains(&"en") && tags.contains(&"fr"), "{tags:?}");
    }

    #[test]
    fn the_language_files_of_a_folder_are_checked_by_their_store_keys_only() {
        let dirs = [fixtures()];
        let (files, unreadable) = package_files(&dirs);
        assert!(unreadable.is_empty(), "{unreadable:?}");
        let tags: Vec<&str> = files.iter().map(|f| f.tag.as_str()).collect();
        assert!(tags.contains(&"de") && tags.contains(&"pt-BR"), "{tags:?}");
        assert!(files
            .iter()
            .filter(|f| f.tag != "en" && f.tag != "fr")
            .all(|f| f.store_only));
        // pt_BR.json also holds `settings.*`: not a foreign-namespace error.
        let report = check_dirs(&dirs);
        assert!(
            report
                .errors
                .iter()
                .all(|issue| issue.code != "foreign-namespace"),
            "{}",
            report.render()
        );
        // The fixtures translate only part of the store: that is reported.
        assert!(report
            .errors
            .iter()
            .any(|issue| issue.code == "missing-key"));
    }

    #[test]
    fn the_first_folder_with_a_language_hides_the_later_ones() {
        let dirs = [fixtures(), fixtures()];
        let (files, _) = package_files(&dirs);
        let de = files.iter().filter(|f| f.tag == "de").count();
        assert_eq!(de, 1);
    }

    #[test]
    fn a_shared_file_without_store_keys_is_not_listed() {
        let other_app = r#"{"settings": {"app": {"title": "Ajustes"}}}"#;
        let report = run(&[file("en", EN), file("fr", FR), shared_file("es", other_app)]);
        assert!(report.is_ok(), "{}", report.render());
        assert!(report.languages.iter().all(|(tag, _)| tag != "es"));
    }

    #[test]
    fn a_shared_file_is_not_held_to_other_apps_keys_but_to_its_own() {
        let shared = r#"{"settings": {"a": 3}, "store": {"title": 4}}"#;
        let report = run(&[file("en", EN), file("fr", FR), shared_file("es", shared)]);
        let problems: Vec<&str> = report
            .errors
            .iter()
            .filter(|issue| issue.code == "invalid-catalog")
            .map(|issue| issue.message.as_str())
            .collect();
        assert_eq!(problems.len(), 1, "{}", report.render());
        assert!(
            problems[0].contains("\"store.title\": expected a string or an object"),
            "{}",
            problems[0]
        );
    }

    #[test]
    fn a_consistent_pair_passes() {
        let report = run(&[file("en", EN), file("fr", FR)]);
        assert!(report.is_ok(), "{}", report.render());
        assert!(report.warnings.is_empty(), "{}", report.render());
    }

    #[test]
    fn the_report_names_each_language_and_its_key_count() {
        let report = run(&[file("en", EN), file("fr", FR)]);
        assert_eq!(
            report.languages,
            [("en".to_string(), 4), ("fr".to_string(), 5)]
        );
        let text = report.render();
        assert!(
            text.starts_with("locales: en (4 keys), fr (5 keys)\n"),
            "{text}"
        );
        assert!(text.ends_with("ok (warnings: 0)\n"), "{text}");
    }

    #[test]
    fn invalid_json_is_an_invalid_catalog() {
        let report = run(&[file("en", EN), file("fr", "{ nope")]);
        assert_eq!(codes(&report), ["invalid-catalog"]);
        assert_eq!(report.errors[0].location, "fr.json");
    }

    #[test]
    fn a_leaf_that_is_not_text_is_an_invalid_catalog() {
        let fr = FR.replace(r#""title": "Boutique""#, r#""title": 3"#);
        let report = run(&[file("en", EN), file("fr", &fr)]);
        assert!(codes(&report).contains(&"invalid-catalog"));
        assert!(codes(&report).contains(&"missing-key"));
    }

    /// The shared rules say there is no `en`; nothing else is checked.
    #[test]
    fn a_missing_english_catalog_is_a_missing_key_and_stops_the_check() {
        let report = run(&[file("fr", FR)]);
        assert_eq!(codes(&report), ["missing-key"]);
        assert!(
            report.errors[0].message.contains("there is no en catalog"),
            "{}",
            report.render()
        );
    }

    #[test]
    fn two_files_for_one_language_are_refused() {
        let report = run(&[file("en", EN), file("fr", FR), file("fr", FR)]);
        assert_eq!(codes(&report), ["duplicate-language"]);
    }

    #[test]
    fn a_key_defined_twice_in_a_file_is_a_duplicate_key() {
        let fr = FR.replace(r#"{"store": {"#, r#"{"store.title": "Magasin", "store": {"#);
        let report = run(&[file("en", EN), file("fr", &fr)]);
        assert_eq!(codes(&report), ["duplicate-key"], "{}", report.render());
    }

    #[test]
    fn a_missing_key_is_reported_by_its_logical_name() {
        let fr = FR.replace(r#""hello": "Bonjour {{name}}""#, r#""other": "x""#);
        let report = run(&[file("en", EN), file("fr", &fr)]);
        let missing: Vec<_> = report
            .errors
            .iter()
            .filter(|issue| issue.code == "missing-key")
            .map(|issue| issue.message.as_str())
            .collect();
        assert_eq!(missing, ["fr has no translation for \"store.hello\""]);
        // Left over after a rename: worth saying, not worth failing.
        assert!(report
            .warnings
            .iter()
            .any(|issue| issue.code == "extra-key"));
    }

    #[test]
    fn a_regional_catalog_may_rely_on_its_parent() {
        let report = run(&[
            file("en", EN),
            file("fr", FR),
            file("fr-CA", r#"{"store": {"title": "Magasin"}}"#),
        ]);
        assert!(report.is_ok(), "{}", report.render());
    }

    #[test]
    fn a_regional_catalog_adding_keys_en_lacks_is_warned() {
        let report = run(&[
            file("en", EN),
            file("fr", FR),
            file("fr-CA", r#"{"store": {"typo": "x"}}"#),
        ]);
        assert!(report.is_ok());
        let codes: Vec<_> = report.warnings.iter().map(|issue| issue.code).collect();
        assert_eq!(codes, ["extra-key"]);
    }

    #[test]
    fn an_empty_value_is_refused() {
        let fr = FR.replace("Boutique", "  ");
        assert_eq!(
            codes(&run(&[file("en", EN), file("fr", &fr)])),
            ["empty-value"]
        );
    }

    #[test]
    fn a_key_outside_the_namespace_is_refused() {
        let report = check(
            &[file("en", r#"{"settings": {"a": "A"}}"#)],
            &["settings.a"],
        );
        assert_eq!(codes(&report), ["foreign-namespace"]);
    }

    #[test]
    fn a_plural_key_needs_every_form_of_its_language() {
        let fr = FR.replace(r#""apps_many": "{{count}} d’apps", "#, "");
        let report = run(&[file("en", EN), file("fr", &fr)]);
        assert_eq!(codes(&report), ["missing-plural"]);
        assert!(
            report.errors[0].message.contains("store.apps_many"),
            "{}",
            report.render()
        );
        // English too, once a key has one form.
        let en = EN.replace(r#""apps_other": "{{count}} apps", "#, "");
        let report = run(&[file("en", &en), file("fr", FR)]);
        assert_eq!(codes(&report), ["missing-plural"], "{}", report.render());
        assert!(report.errors[0].location.starts_with("en"));
    }

    /// The forms come from CLDR for every language: German needs one and
    /// other, Polish also few and many.
    #[test]
    fn a_language_pack_is_held_to_its_cldr_plural_forms() {
        let de = r#"{"store": {"title": "Laden", "apps_one": "{{count}} App", "apps_other": "{{count}} Apps", "hello": "Hallo {{name}}"}}"#;
        let report = run(&[file("en", EN), file("de", de)]);
        assert!(report.is_ok(), "{}", report.render());
        let report = run(&[file("en", EN), file("pl", de)]);
        assert_eq!(codes(&report), ["missing-plural"], "{}", report.render());
    }

    #[test]
    fn a_form_the_language_never_selects_is_a_warning() {
        let en = EN.replace(
            r#""apps_one""#,
            r#""apps_few": "{{count}} apps", "apps_one""#,
        );
        let report = run(&[file("en", &en), file("fr", FR)]);
        assert!(report.is_ok(), "{}", report.render());
        assert_eq!(report.warnings.len(), 1, "{}", report.render());
        assert_eq!(report.warnings[0].code, "unused-plural-form");
    }

    #[test]
    fn plural_in_en_and_plain_in_a_language_is_refused() {
        let fr = r#"{"store": {"title": "Boutique", "apps": "{{count}} apps", "hello": "Bonjour {{name}}"}}"#;
        let report = run(&[file("en", EN), file("fr", fr)]);
        assert_eq!(codes(&report), ["missing-plural"]);
    }

    #[test]
    fn plural_in_a_language_and_plain_in_en_is_refused() {
        let en = EN.replace(
            r#""apps_one": "{{count}} app", "apps_other": "{{count}} apps""#,
            r#""apps": "Apps: {{count}}""#,
        );
        let report = run(&[file("en", &en), file("fr", FR)]);
        assert!(
            codes(&report).contains(&"plural-mismatch"),
            "{}",
            report.render()
        );
    }

    #[test]
    fn a_key_both_plain_and_plural_is_refused() {
        let en = EN.replace(r#""title": "Store""#, r#""title": "Store", "apps": "Apps""#);
        let report = run(&[file("en", &en), file("fr", FR)]);
        assert!(codes(&report).contains(&"plural-mismatch"));
    }

    #[test]
    fn placeholders_must_match_en_but_count_may_be_left_out() {
        let fr = FR.replace("Bonjour {{name}}", "Bonjour {{nom}}");
        let report = run(&[file("en", EN), file("fr", &fr)]);
        assert_eq!(codes(&report), ["placeholder"]);
        let fr = FR.replace(
            r#""apps_many": "{{count}} d’apps""#,
            r#""apps_many": "des apps""#,
        );
        assert!(run(&[file("en", EN), file("fr", &fr)]).is_ok());
    }

    /// The store's catalogs keep to plain `{{names}}`, whatever the shared
    /// resolver could expand (a `$t()` to itself is also a loop).
    #[test]
    fn unsupported_syntax_is_refused() {
        for bad in [
            "{{n, number}}",
            "$t(store.title)",
            "$t(store.hello)",
            "{{open",
            "close}}",
            "{{}}",
        ] {
            let en = EN.replace("Store", bad);
            let report = run(&[file("en", &en)]);
            let codes = codes(&report);
            assert!(codes.contains(&"syntax"), "{bad}: {}", report.render());
            assert!(
                codes
                    .iter()
                    .all(|code| ["syntax", "nesting"].contains(code)),
                "{bad}: {}",
                report.render()
            );
        }
    }

    /// What `placeholders` refuses, one form at a time, with its reason.
    #[test]
    fn placeholders_refuse_what_the_run_time_would_read_otherwise() {
        for (bad, why) in [
            ("{{n, number}}", "formats are not supported"),
            ("{{n,number}}", "formats are not supported"),
            ("{{n,}}", "formats are not supported"),
            ("{{a b}}", "a blank or spaced name"),
            ("{{}}", "a blank or spaced name"),
            ("{{ }}", "a blank or spaced name"),
            ("{{a}} {{b", "an unclosed {{"),
            ("{{", "an unclosed {{"),
            ("$t(store.title)", "$t() nesting is not supported"),
            ("x $t(", "$t() nesting is not supported"),
            ("{{a}} $t(k, {})", "$t() nesting is not supported"),
            ("close}}", "a }} without its {{"),
            ("{{a}} }}", "a }} without its {{"),
        ] {
            let why_not = placeholders(bad).expect_err(bad);
            assert!(why_not.contains(why), "{bad}: {why_not}");
        }
    }

    /// Parity with the run time: for strings the store accepts, the names
    /// found are the crate's own, and the resolver fills every one of them
    /// (a name it did not fill would stay `{{name}}` in the text).
    #[test]
    fn accepted_placeholders_are_the_ones_the_run_time_fills() {
        use std::sync::Arc;

        for (value, expected) in [
            ("Hello {{name}}", vec!["name"]),
            ("{{count}} apps", vec!["count"]),
            ("{{a}}{{b}} and {{a}} again", vec!["a", "b"]),
            ("{{ spaced }}", vec!["spaced"]),
            ("{{a}}\n{{b}}", vec!["a", "b"]),
            (
                "{{dotted.name}} {{under_score}}",
                vec!["dotted.name", "under_score"],
            ),
            ("« {{x}} » ?", vec!["x"]),
            ("{ not {a} } placeholders", vec![]),
            ("No placeholder", vec![]),
            ("", vec![]),
        ] {
            let names = placeholders(value).unwrap_or_else(|why| panic!("{value}: {why}"));
            assert_eq!(
                names.iter().map(String::as_str).collect::<Vec<_>>(),
                expected,
                "{value}"
            );
            // The crate reads the same names.
            let crate_names = shared::placeholders(value);
            assert_eq!(
                crate_names.iter().copied().collect::<Vec<_>>(),
                expected,
                "{value}"
            );
            // And the resolver fills each one of them.
            let mut catalog = Catalog::default();
            let json = serde_json::json!({ "store.probe": value }).to_string();
            catalog.add_json("en.json".to_string(), "en", &json, true);
            let i18n = hyprnux_i18n::I18n::english(Arc::new(catalog));
            let args = names.iter().fold(hyprnux_i18n::Args::new(), |args, name| {
                args.var(name.as_str(), format!("<{name}>"))
            });
            let shown = i18n.t("store.probe", &args);
            for name in &names {
                assert!(shown.contains(&format!("<{name}>")), "{value}: {shown}");
            }
            assert!(!shown.contains("{{"), "{value}: {shown}");
        }
    }

    #[test]
    fn a_straight_apostrophe_is_refused() {
        let fr = FR.replace("d’apps", "d'apps");
        assert_eq!(
            codes(&run(&[file("en", EN), file("fr", &fr)])),
            ["typography"]
        );
    }

    #[test]
    fn the_keys_of_the_code_and_of_en_must_agree() {
        let report = check(
            &[file("en", EN)],
            &["store.title", "store.apps", "store.nope"],
        );
        let found: Vec<(&str, &str)> = report
            .errors
            .iter()
            .map(|issue| (issue.code, issue.message.as_str()))
            .collect();
        assert_eq!(
            found,
            [
                (
                    "unknown-key",
                    "store.nope is used by the code but not in en"
                ),
                ("unused-key", "store.hello is in en but no code uses it"),
            ]
        );
    }

    #[test]
    fn a_plural_key_is_used_by_its_base_name() {
        assert_eq!(base_of("store.apps_one"), "store.apps");
        assert_eq!(base_of("store.apps"), "store.apps");
        assert_eq!(base_of("store.menu.close"), "store.menu.close");
    }

    /// `key` alone, in `en` and `fr`, as a dotted catalog of each.
    fn one_string(key: &str, en: &str, fr: &str) -> Report {
        let catalog = |text: &str| serde_json::json!({ key: text }).to_string();
        check(
            &[file("en", &catalog(en)), file("fr", &catalog(fr))],
            &[base_of(key)],
        )
    }

    fn basic_words(report: &Report) -> Vec<(&str, &str)> {
        report
            .errors
            .iter()
            .filter(|issue| issue.code == "basic-word")
            .map(|issue| (issue.location.as_str(), issue.message.as_str()))
            .collect()
    }

    #[test]
    fn a_basic_string_with_a_forbidden_word_fails_and_an_advanced_one_passes() {
        let report = one_string("store.review.title", "Install it", "Installer le paquet");
        assert_eq!(codes(&report), ["basic-word"], "{}", report.render());
        let (language, message) = basic_words(&report)[0];
        assert_eq!(language, "fr");
        assert!(
            message.starts_with("store.review.title says “paquet”"),
            "{message}"
        );
        for key in ["store.review.advanced.title", "store.review.detail"] {
            let report = one_string(key, "Install it", "Installer le paquet");
            assert!(report.is_ok(), "{key}: {}", report.render());
        }
    }

    /// Every word, in every form and case, in both languages: refused in
    /// Basic, accepted in Advanced.
    #[test]
    fn every_forbidden_word_fails_in_basic_and_passes_in_advanced() {
        for (word, plurals) in wording::FORBIDDEN {
            for form in std::iter::once(word).chain(plurals.iter()) {
                let mut capital = form.chars();
                let capital: String = capital
                    .next()
                    .into_iter()
                    .flat_map(char::to_uppercase)
                    .chain(capital)
                    .collect();
                for shown in [form.to_string(), form.to_uppercase(), capital] {
                    let text = format!("Une ligne avec {shown}, ici.");
                    let report = one_string("store.review.title", &text, &text);
                    let expected = format!("store.review.title says “{word}”");
                    let found = basic_words(&report);
                    assert_eq!(found.len(), 2, "{shown}: {}", report.render());
                    for (language, (tag, message)) in ["en", "fr"].iter().zip(found) {
                        assert_eq!(*language, tag);
                        assert!(message.starts_with(&expected), "{shown}: {message}");
                    }
                    for key in ["store.review.advanced.title", "store.review.title.detail"] {
                        let report = one_string(key, &text, &text);
                        assert!(report.is_ok(), "{key}, {shown}: {}", report.render());
                    }
                }
            }
        }
    }

    /// A promise is refused under every key, Basic or Advanced; the safety
    /// line and the denial the catalogs hold pass.
    #[test]
    fn a_promise_word_fails_at_every_level_and_the_signature_line_passes() {
        for key in [
            "store.review.title",
            "store.review.advanced.title",
            "store.review.title.detail",
        ] {
            let report = one_string(key, "Hyprnux approved", "Validé par Hyprnux");
            assert_eq!(
                codes(&report),
                ["promise-word", "promise-word"],
                "{key}: {}",
                report.render()
            );
            let report = one_string(
                key,
                "Signature checked when installing",
                "Signature vérifiée à l’installation",
            );
            assert!(report.is_ok(), "{key}: {}", report.render());
        }
    }

    #[test]
    fn a_plural_key_is_held_to_basic_by_its_base_name() {
        let en = r#"{"store.updates_one": "{{count}} package", "store.updates_other": "{{count}} packages", "store.list.detail_one": "{{count}} package", "store.list.detail_other": "{{count}} packages"}"#;
        let report = check(&[file("en", en)], &["store.updates", "store.list.detail"]);
        let keys: Vec<&str> = basic_words(&report)
            .into_iter()
            .map(|(_, message)| message.split(' ').next().unwrap_or(""))
            .collect();
        assert_eq!(keys, ["store.updates_one", "store.updates_other"]);
    }

    /// A pages folder: one manifest with a Basic and an Advanced control, and
    /// an `en` and a `fr` catalog that give both languages the same texts.
    fn pages(scratch: &crate::test_support::Scratch, basic: &str, advanced: &str) -> PathBuf {
        let dir = scratch.path().join("hyprnux-store");
        std::fs::create_dir_all(dir.join("locales")).unwrap();
        let manifest = r#"{"name": "$store.page.name", "sections": [{"controls": [
            {"type": "toggle", "label": "$store.page.plain.label"},
            {"type": "toggle", "advanced": true, "label": "$store.page.expert.label",
             "info": "$store.page.expert.info"}]}]}"#;
        std::fs::write(dir.join("page.json"), manifest).unwrap();
        let catalog = serde_json::json!({"store": {"page": {
            "name": "Page",
            "plain": {"label": basic},
            "expert": {"label": advanced, "info": advanced},
        }}});
        for tag in ["en", "fr"] {
            std::fs::write(dir.join(format!("locales/{tag}.json")), catalog.to_string()).unwrap();
        }
        dir
    }

    #[test]
    fn a_forbidden_word_in_a_basic_settings_string_is_refused() {
        let scratch = crate::test_support::Scratch::new("settings-basic-word");
        let dir = pages(&scratch, "Choose a package", "Choose an app");
        let report = check_settings(&dir);
        assert_eq!(codes(&report), ["basic-word", "basic-word"]);
        let found = basic_words(&report);
        assert_eq!(found[0].0, "settings/en");
        assert_eq!(found[1].0, "settings/fr");
        for (_, message) in found {
            assert!(
                message.starts_with("store.page.plain.label says “package”"),
                "{message}"
            );
        }
    }

    #[test]
    fn a_promise_word_in_a_settings_string_is_refused_at_every_level() {
        let scratch = crate::test_support::Scratch::new("settings-promise-word");
        let dir = pages(
            &scratch,
            "Hyprnux ne vérifie pas ces apps",
            "Apps vérifiées par Hyprnux",
        );
        let report = check_settings(&dir);
        // The Advanced label and its info, in each language.
        assert_eq!(codes(&report), ["promise-word"; 4], "{}", report.render());
        let dir = pages(&scratch, "Certified apps", "Choose an app");
        assert_eq!(codes(&check_settings(&dir)), ["promise-word"; 2]);
    }

    #[test]
    fn the_same_word_in_an_advanced_settings_string_is_accepted() {
        let scratch = crate::test_support::Scratch::new("settings-advanced-word");
        let dir = pages(&scratch, "Choose an app", "Choose a package, a paquet");
        let report = check_settings(&dir);
        assert!(report.is_ok(), "{}", report.render());
        let languages: Vec<&str> = report.languages.iter().map(|(t, _)| t.as_str()).collect();
        assert_eq!(languages, ["settings/en", "settings/fr"]);
    }

    #[test]
    fn a_settings_string_of_thirteen_words_is_refused_at_every_level() {
        let scratch = crate::test_support::Scratch::new("settings-long-text");
        let thirteen = "one two three four five six seven eight nine ten eleven twelve thirteen";
        let dir = pages(&scratch, thirteen, "Choose an app");
        let report = check_settings(&dir);
        assert_eq!(codes(&report), ["long-text"; 2], "{}", report.render());
        assert!(
            report
                .render()
                .contains("store.page.plain.label has 13 words"),
            "{}",
            report.render()
        );
        // The Advanced label and its info, in each language.
        let dir = pages(&scratch, "Choose an app", thirteen);
        assert_eq!(codes(&check_settings(&dir)), ["long-text"; 4]);
    }

    #[test]
    fn a_settings_string_of_twelve_words_passes() {
        let scratch = crate::test_support::Scratch::new("settings-twelve-words");
        let twelve = "one two three four five six seven eight nine ten eleven twelve";
        let dir = pages(&scratch, twelve, twelve);
        let report = check_settings(&dir);
        assert!(report.is_ok(), "{}", report.render());
    }

    #[test]
    fn a_lone_punctuation_mark_is_not_a_word() {
        let french = "Désactivé : ce bouton ne met à jour que le système.";
        assert_eq!(word_count(french), 10);
        assert_eq!(word_count("a — b … c"), 3);
        assert_eq!(word_count("  "), 0);
        assert_eq!(word_count("Mise à jour 2 fois"), 5);
    }

    const THIRTEEN: &str =
        "one two three four five six seven eight nine ten eleven twelve thirteen";
    const TWELVE: &str = "one two three four five six seven eight nine ten eleven twelve";

    fn long_texts(report: &Report) -> Vec<(&str, &str)> {
        report
            .errors
            .iter()
            .filter(|issue| issue.code == "long-text")
            .map(|issue| (issue.location.as_str(), issue.message.as_str()))
            .collect()
    }

    /// An error, like in Settings: `--check-locales` fails.
    #[test]
    fn a_basic_app_string_of_thirteen_words_is_refused() {
        let report = one_string("store.review.title", THIRTEEN, "Installer");
        assert!(!report.is_ok(), "{}", report.render());
        assert_eq!(codes(&report), ["long-text"], "{}", report.render());
        let refused = long_texts(&report);
        assert_eq!(refused.len(), 1, "{}", report.render());
        let (language, message) = refused[0];
        assert_eq!(language, "en");
        assert!(
            message.starts_with("store.review.title has 13 words: 12 at most"),
            "{message}"
        );
    }

    #[test]
    fn an_advanced_app_string_of_thirteen_words_is_not_refused() {
        for key in ["store.review.advanced.title", "store.review.detail"] {
            let report = one_string(key, THIRTEEN, THIRTEEN);
            assert!(report.is_ok(), "{key}: {}", report.render());
            assert!(report.warnings.is_empty(), "{key}: {}", report.render());
        }
    }

    #[test]
    fn a_basic_app_string_of_twelve_words_is_not_refused() {
        let report = one_string("store.review.title", TWELVE, TWELVE);
        assert!(report.is_ok(), "{}", report.render());
        assert!(report.warnings.is_empty(), "{}", report.render());
    }

    #[test]
    fn a_listed_exception_may_hold_fifteen_words_in_any_language_and_not_sixteen() {
        let fifteen = format!("{THIRTEEN} fourteen fifteen");
        let sixteen = format!("{fifteen} sixteen");
        for (key, _) in LONG_TEXT_EXCEPTIONS {
            let report = one_string(key, &fifteen, &fifteen);
            assert!(report.is_ok(), "{key}: {}", report.render());
            let report = one_string(key, &fifteen, &sixteen);
            assert_eq!(codes(&report), ["long-text"], "{key}: {}", report.render());
            assert_eq!(report.errors[0].location, "fr");
            assert!(
                report.errors[0]
                    .message
                    .starts_with(&format!("{key} has 16 words: 15 at most")),
                "{}",
                report.errors[0].message
            );
        }
        // A neighbour that is not listed keeps the cap of 12.
        let report = one_string("store.aur.review.other", &fifteen, &fifteen);
        assert_eq!(codes(&report), ["long-text"; 2], "{}", report.render());
    }

    #[test]
    fn a_plural_form_of_a_listed_key_takes_the_exception() {
        let fifteen = format!("{THIRTEEN} fourteen fifteen");
        let key = format!("{}_one", LONG_TEXT_EXCEPTIONS[0].0);
        let other = key.replace("_one", "_other");
        let text = serde_json::json!({ key.as_str(): fifteen, other.as_str(): fifteen });
        let report = check(
            &[file("en", &text.to_string())],
            &[LONG_TEXT_EXCEPTIONS[0].0],
        );
        assert!(report.is_ok(), "{}", report.render());
    }

    /// The list cannot rot: every key exists in the compiled-in `en` and is
    /// over 12 words in `en` or `fr`, and the reasons are written.
    #[test]
    fn every_long_text_exception_is_still_needed() {
        let mut catalog = Catalog::default();
        for (tag, text) in catalog::BUILTIN {
            catalog.add_json(catalog::builtin_source(tag), tag, text, true);
        }
        let words_of = |tag: &str, key: &str| -> Option<usize> {
            let table = catalog.table(tag)?;
            table
                .iter()
                .filter(|(name, _)| base_of(name) == key)
                .map(|(_, entry)| word_count(&entry.value))
                .max()
        };
        for (key, reason) in LONG_TEXT_EXCEPTIONS {
            assert!(!reason.trim().is_empty(), "{key} has no reason");
            assert!(words_of("en", key).is_some(), "{key} is not in en");
            let longest = ["en", "fr"]
                .iter()
                .filter_map(|tag| words_of(tag, key))
                .max()
                .unwrap_or(0);
            assert!(
                longest > MAX_WORDS,
                "{key} has {longest} words at most: drop it from LONG_TEXT_EXCEPTIONS"
            );
            assert!(longest <= MAX_WORDS_EXCEPTION, "{key} has {longest} words");
        }
        let mut keys: Vec<&str> = LONG_TEXT_EXCEPTIONS.iter().map(|(key, _)| *key).collect();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(
            keys.len(),
            LONG_TEXT_EXCEPTIONS.len(),
            "a key is listed twice"
        );
    }

    #[test]
    fn a_nested_settings_reference_is_not_wording() {
        let scratch = crate::test_support::Scratch::new("settings-nesting");
        let dir = pages(&scratch, "Choose an app", "Choisir une application");
        let manifest = dir.join("page.json");
        let text = std::fs::read_to_string(&manifest).unwrap();
        // A Basic string that only nests a key whose path holds a word.
        std::fs::write(
            &manifest,
            text.replace("$store.page.name", "$store.page.package"),
        )
        .unwrap();
        let catalog = r#"{"store": {"page": {"package": "$t(store.page.plain.package)", "plain": {"label": "x"}}}}"#;
        std::fs::write(dir.join("locales/en.json"), catalog).unwrap();
        assert!(check_settings(&dir).is_ok());
    }

    #[test]
    fn a_settings_page_or_catalog_that_does_not_parse_is_reported() {
        let scratch = crate::test_support::Scratch::new("settings-invalid");
        let dir = pages(&scratch, "Choose an app", "Choisir une application");
        std::fs::write(dir.join("broken.json"), "[]").unwrap();
        std::fs::write(dir.join("locales/fr.json"), "{ nope").unwrap();
        let report = check_settings(&dir);
        assert_eq!(codes(&report), ["invalid-manifest", "invalid-catalog"]);
    }

    #[test]
    fn the_stores_settings_catalogs_use_plain_words_in_basic() {
        let dir = settings_pages::pages_dir(&Scope::test_user()).expect("the checkout's pages");
        let report = check_settings(&dir);
        assert!(report.is_ok(), "\n{}", report.render());
        let tags: Vec<&str> = report
            .languages
            .iter()
            .map(|(tag, _)| tag.as_str())
            .collect();
        assert_eq!(tags, ["settings/en", "settings/fr"]);
    }

    #[test]
    fn the_report_ends_with_the_counts() {
        let report = run(&[file("en", EN), file("fr", "{")]);
        assert!(
            report.render().ends_with("errors: 1, warnings: 0\n"),
            "{}",
            report.render()
        );
    }
}
