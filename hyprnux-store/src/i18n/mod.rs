//! Localization: the shared `hyprnux-i18n` crate (i18next JSON v4
//! catalogs, CLDR fallback chains and plural rules, ICU number formats),
//! read the way Settings reads it, behind typed keys.
//!
//! - [`language`]: whose files decide the language (`--lang`, the shell
//!   config, the next-login baseline), and the store's own region policy.
//! - [`catalog`]: the `locales/<tag>.json` files (`en` and `fr` compiled in).
//! - [`keys`]: every key the code uses, as typed constants.
//! - [`check`]: the `--check-locales` report.
//! - [`wording`]: which keys are Advanced, and the words Basic never uses.
//! - [`settings_pages`]: which strings of the Settings catalogs are Advanced.
//!
//! [`I18n`] turns a [`Key`] into display text with the crate's rules:
//! fallback through the CLDR chain (a key missing everywhere shows its
//! path, logged once), plural forms (`K_zero` for an exact zero, then the
//! CLDR category of the language providing the string, then `K_other`,
//! then `K`), `{{name}}` and `{{count}}` (digits of the formatting region,
//! `i18n.region`, whatever language the string is in), and French
//! typography on the final text of a French UI. A language pack's `$t()`
//! nesting expands within the crate's size budget; the store's own
//! catalogs use none (`--check-locales` refuses it). A variable's value is
//! inserted as is, never read as a template.

pub mod catalog;
pub mod check;
pub mod keys;
pub mod language;
pub mod settings_pages;
pub mod wording;

use std::sync::Arc;

use hyprnux_i18n::{Args, Catalog, Locale, Num};

pub use keys::Key;

use language::{Paths, Resolved, Scope};

/// The UI language and its strings.
pub struct I18n {
    inner: hyprnux_i18n::I18n,
    locale: Locale,
    /// The region numbers are formatted for: it may differ from the
    /// language's, and changes on its own.
    region: Locale,
}

impl std::fmt::Debug for I18n {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("I18n")
            .field("locale", &self.locale.to_string())
            .finish_non_exhaustive()
    }
}

impl I18n {
    /// The language of this run (`--lang` or the desktop's, see
    /// [`language`]) with its catalogs, from the files this process may
    /// read ([`Scope::of_process`]).
    pub fn resolve(language_override: Option<&str>) -> Self {
        let scope = Scope::of_process();
        let resolved = language::resolve_from(language_override, &Paths::of(&scope));
        let catalog = catalog::load(&resolved.chain, &catalog::tier_dirs(&scope));
        Self::new(resolved, catalog)
    }

    fn new(resolved: Resolved, catalog: Catalog) -> Self {
        let Resolved {
            locale,
            chain,
            region,
        } = resolved;
        Self {
            inner: hyprnux_i18n::I18n::with_region(
                Arc::new(catalog),
                locale.clone(),
                chain,
                region.clone(),
            ),
            locale,
            region,
        }
    }

    /// The compiled-in catalogs only, speaking `tag` (English when it is no
    /// language tag): tests must not depend on the language files of the
    /// machine they run on.
    #[cfg(test)]
    pub(crate) fn builtin_for(tag: &str) -> Self {
        Self::builtin_resolved(Resolved::of(test_locale(tag)))
    }

    /// [`builtin_for`](Self::builtin_for), formatting numbers for `region`.
    #[cfg(test)]
    pub(crate) fn builtin_with_region(tag: &str, region: &Locale) -> Self {
        Self::builtin_resolved(Resolved::of(test_locale(tag)).with_region(region.clone()))
    }

    #[cfg(test)]
    fn builtin_resolved(resolved: Resolved) -> Self {
        let catalog = catalog::load(&resolved.chain, &[]);
        Self::new(resolved, catalog)
    }

    /// The UI language as the catalog reads it: the resolved tag, or `en`
    /// when the catalog's tag rules refuse it. Its shorter forms are the
    /// catalog's own fallbacks ([`Localized::get`](crate::catalog::Localized::get)).
    pub fn catalog_lang(&self) -> crate::catalog::Lang {
        self.locale
            .to_string()
            .parse()
            .unwrap_or_else(|_| "en".parse().expect("`en` is a language tag"))
    }

    /// What this `I18n` speaks and formats numbers for, the resolved
    /// language and the formatting region: a text built from it is stale
    /// once either differs. A change of region alone changes the digits.
    pub fn speech(&self) -> (Locale, Locale) {
        (self.locale.clone(), self.region.clone())
    }

    /// The text of `key`.
    pub fn t(&self, key: Key) -> String {
        self.inner.t(key.path(), &Args::new())
    }

    /// The text of `key` in the plural form of `count`, with `{{count}}`
    /// filled in.
    pub fn t_count(&self, key: Key, count: u64) -> String {
        self.inner.t(key.path(), &Args::new().count(count))
    }

    /// The text of `key` in the plural form of `count`, with `{{count}}`
    /// and each `{{name}}` of `vars` filled in.
    pub fn t_count_with(&self, key: Key, count: u64, vars: &[(&str, &str)]) -> String {
        let args = vars
            .iter()
            .fold(Args::new().count(count), |args, (name, value)| {
                args.var(*name, *value)
            });
        self.inner.t(key.path(), &args)
    }

    /// The text of `key` with each `{{name}}` filled from `vars`. A value
    /// is inserted as is: a `$t()` or a `{{…}}` in it stays text.
    pub fn t_with(&self, key: Key, vars: &[(&str, &str)]) -> String {
        let args = vars
            .iter()
            .fold(Args::new(), |args, (name, value)| args.var(*name, *value));
        self.inner.t(key.path(), &args)
    }

    /// `number` with the digits, grouping and decimal mark of the
    /// formatting region (`i18n.region`): `1,234.5`, `1 234,5`.
    pub fn format_number(&self, number: impl Into<Num>) -> String {
        self.inner.format_number(number)
    }
}

/// `tag` as a locale, English when it is no language tag (tests only).
#[cfg(test)]
fn test_locale(tag: &str) -> Locale {
    hyprnux_i18n::locale::parse_tag(tag).unwrap_or_else(hyprnux_i18n::locale::english)
}

/// French typography on a final text, as a French UI shows it (tests
/// only: the shared crate applies it to every resolved string): an
/// existing space becomes a no-break space after `«` and before `»`, `?`,
/// `!`, `;`, `:`. It never inserts a space, so `19:00` and `http://` are
/// untouched.
///
/// Only the typography: the text is not interpolated, so a `{{x}}` or a
/// `$t()` in it stays as written. The crate keeps its own rule private
/// and its only public way to it, `I18n::fill`, also expands those, so
/// the rule is repeated here; a test keeps the two equal.
#[cfg(test)]
pub fn french_typography(text: &str) -> String {
    const NBSP: char = '\u{a0}';
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut prev: Option<char> = None;
    while let Some(c) = chars.next() {
        let next = chars.peek().copied();
        let no_break = c == ' '
            && (prev == Some('\u{ab}') || matches!(next, Some('\u{bb}' | '?' | '!' | ';' | ':')));
        out.push(if no_break { NBSP } else { c });
        prev = Some(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::*;
    use crate::test_support::Scratch;
    use hyprnux_i18n::locale::parse_tag;

    const KEY: Key = keys::NAV_DISCOVER;

    fn tag(text: &str) -> Locale {
        parse_tag(text).unwrap_or_else(|| panic!("{text} is a tag"))
    }

    /// Test catalogs: `(tag, JSON)`.
    fn catalog_of(files: &[(&str, &str)]) -> Catalog {
        let mut catalog = Catalog::default();
        for (tag, json) in files {
            catalog.add_json(format!("{tag}.json"), tag, json, true);
        }
        catalog
    }

    /// An `I18n` over test catalogs, speaking `tag`.
    fn with(tag_text: &str, files: &[(&str, &str)]) -> I18n {
        I18n::new(Resolved::of(tag(tag_text)), catalog_of(files))
    }

    /// An `I18n` speaking `ui` over the built-in catalogs and the files of
    /// `dir`, as a run that found `dir` among its tiers.
    fn from_folder(ui: &str, dir: &Path) -> I18n {
        let resolved = Resolved::of(tag(ui));
        let catalog = catalog::load(&resolved.chain, &[dir.to_path_buf()]);
        I18n::new(resolved, catalog)
    }

    /// The shared crate's stderr lines start with the store's name: `main`
    /// sets it before parsing the command line, the first thing that may
    /// resolve a language.
    #[test]
    fn main_names_the_app_before_anything_logs() {
        let main = include_str!("../main.rs");
        let named = main.find(concat!("set_app_name(", "\"hyprnux-store\")"));
        let parsed = main.find(concat!("cli::", "parse_os("));
        assert!(named.is_some() && parsed.is_some(), "{named:?} {parsed:?}");
        assert!(named < parsed, "{named:?} {parsed:?}");
    }

    #[test]
    fn the_catalog_reads_the_ui_language_or_english() {
        assert_eq!(I18n::builtin_for("pt-BR").catalog_lang().as_str(), "pt-BR");
        assert_eq!(I18n::builtin_for("fr").catalog_lang().as_str(), "fr");
        // `C` is no language: English.
        assert_eq!(I18n::builtin_for("C").catalog_lang().as_str(), "en");
    }

    #[test]
    fn a_key_resolves_in_the_ui_language() {
        let i18n = I18n::builtin_for("fr");
        assert_eq!(i18n.t(KEY), "Découvrir");
        let i18n = I18n::builtin_for("en");
        assert_eq!(i18n.t(KEY), "Discover");
    }

    #[test]
    fn a_regional_ui_falls_back_to_its_language() {
        let i18n = with(
            "fr-CA",
            &[
                ("en", r#"{"store.nav.discover": "Home"}"#),
                ("fr", r#"{"store.nav.discover": "Accueil"}"#),
            ],
        );
        assert_eq!(i18n.t(KEY), "Accueil");
    }

    #[test]
    fn a_regional_file_only_needs_the_strings_that_differ() {
        let i18n = with(
            "fr-CA",
            &[
                (
                    "en",
                    r#"{"store.nav.discover": "Home", "store.app.title": "Store"}"#,
                ),
                (
                    "fr",
                    r#"{"store.nav.discover": "Accueil", "store.app.title": "Boutique"}"#,
                ),
                ("fr-CA", r#"{"store.app.title": "Magasin"}"#),
            ],
        );
        assert_eq!(i18n.t(keys::APP_TITLE), "Magasin");
        assert_eq!(i18n.t(KEY), "Accueil");
    }

    /// CLDR's parents: `es-MX` goes through `es-419`, `en-GB` through
    /// `en-001`, and `zh-TW` through `zh-Hant`, never the simplified `zh`.
    #[test]
    fn a_regional_ui_walks_the_cldr_parents() {
        let scratch = Scratch::new("i18n-cldr-parents");
        let packs = [
            ("es", "Descubrir"),
            ("es-419", "Explorar"),
            ("en-001", "Discover (intl)"),
            ("zh", "发现"),
        ];
        for (pack, text) in packs {
            let json = serde_json::json!({ "store.nav.discover": text }).to_string();
            std::fs::write(scratch.path().join(format!("{pack}.json")), json).unwrap();
        }
        assert_eq!(from_folder("es-MX", scratch.path()).t(KEY), "Explorar");
        assert_eq!(from_folder("es-ES", scratch.path()).t(KEY), "Descubrir");
        assert_eq!(
            from_folder("en-GB", scratch.path()).t(KEY),
            "Discover (intl)"
        );
        assert_eq!(from_folder("zh-TW", scratch.path()).t(KEY), "Discover");
        assert_eq!(from_folder("zh-CN", scratch.path()).t(KEY), "发现");
    }

    /// A file named with a script the language implies (`zh-Hans`) is
    /// stored under its canonical tag (`zh`), where a `zh-CN` UI looks.
    #[test]
    fn a_script_file_meets_its_regional_ui_on_the_canonical_tag() {
        let scratch = Scratch::new("i18n-canonical-file");
        std::fs::write(
            scratch.path().join("zh-Hans.json"),
            r#"{"store": {"nav": {"discover": "发现"}}}"#,
        )
        .unwrap();
        assert_eq!(from_folder("zh-CN", scratch.path()).t(KEY), "发现");
        assert_eq!(from_folder("zh-Hans", scratch.path()).t(KEY), "发现");
    }

    #[test]
    fn a_key_missing_from_the_language_comes_from_english() {
        let i18n = with(
            "fr",
            &[("en", r#"{"store.nav.discover": "Home"}"#), ("fr", r#"{}"#)],
        );
        assert_eq!(i18n.t(KEY), "Home");
    }

    #[test]
    fn a_key_missing_everywhere_shows_its_path() {
        let i18n = with("en", &[("en", r#"{}"#)]);
        assert_eq!(i18n.t(KEY), "store.nav.discover");
    }

    #[test]
    fn the_plural_form_follows_the_language_providing_the_string() {
        let files = [
            (
                "en",
                r#"{"store.nav.discover_one": "{{count}} app", "store.nav.discover_other": "{{count}} apps"}"#,
            ),
            (
                "fr",
                r#"{"store.nav.discover_one": "{{count}} app", "store.nav.discover_many": "{{count}} d’apps", "store.nav.discover_other": "{{count}} apps"}"#,
            ),
        ];
        let en = with("en", &files);
        assert_eq!(en.t_count(KEY, 0), "0 apps");
        assert_eq!(en.t_count(KEY, 1), "1 app");
        assert_eq!(en.t_count(KEY, 2), "2 apps");
        let fr = with("fr", &files);
        assert_eq!(fr.t_count(KEY, 0), "0 app");
        assert_eq!(fr.t_count(KEY, 1), "1 app");
        assert_eq!(fr.t_count(KEY, 5), "5 apps");
        assert_eq!(fr.t_count(KEY, 2_000_000), "2\u{202f}000\u{202f}000 d’apps");
    }

    /// A Polish pack gets Polish forms: 2-4 and 22-24 are `few`, 5-21
    /// `many`.
    #[test]
    fn a_polish_pack_gets_its_cldr_forms() {
        let i18n = with(
            "pl",
            &[
                ("en", r#"{"store.nav.discover_other": "{{count}} apps"}"#),
                (
                    "pl",
                    r#"{"store.nav.discover_one": "{{count}} aplikacja", "store.nav.discover_few": "{{count}} aplikacje", "store.nav.discover_many": "{{count}} aplikacji", "store.nav.discover_other": "{{count}} aplikacji (ułamek)"}"#,
                ),
            ],
        );
        assert_eq!(i18n.t_count(KEY, 1), "1 aplikacja");
        assert_eq!(i18n.t_count(KEY, 2), "2 aplikacje");
        assert_eq!(i18n.t_count(KEY, 5), "5 aplikacji");
        assert_eq!(i18n.t_count(KEY, 22), "22 aplikacje");
    }

    #[test]
    fn an_exact_zero_form_beats_the_category() {
        let i18n = with(
            "en",
            &[(
                "en",
                r#"{"store.nav.discover_zero": "No apps", "store.nav.discover_other": "{{count}} apps"}"#,
            )],
        );
        assert_eq!(i18n.t_count(KEY, 0), "No apps");
        assert_eq!(i18n.t_count(KEY, 3), "3 apps");
    }

    #[test]
    fn a_plain_key_serves_every_count() {
        let i18n = with(
            "en",
            &[("en", r#"{"store.nav.discover": "Apps: {{count}}"}"#)],
        );
        assert_eq!(i18n.t_count(KEY, 4), "Apps: 4");
    }

    #[test]
    fn counts_are_grouped_by_the_formatting_region_not_the_string_language() {
        let files = [("en", r#"{"store.nav.discover_other": "{{count}} apps"}"#)];
        let en_ui = |region: &str| {
            I18n::new(
                Resolved::of(tag("en")).with_region(tag(region)),
                catalog_of(&files),
            )
        };
        assert_eq!(en_ui("en").t_count(KEY, 1234), "1,234 apps");
        // An English string, French digits: the region decides.
        assert_eq!(en_ui("fr-FR").t_count(KEY, 1234), "1\u{202f}234 apps");
        assert_eq!(en_ui("de-DE").t_count(KEY, 1234), "1.234 apps");
    }

    #[test]
    fn variables_are_filled_by_name() {
        let i18n = with(
            "en",
            &[("en", r#"{"store.nav.discover": "Install {{ name }}?"}"#)],
        );
        assert_eq!(i18n.t_with(KEY, &[("name", "Firefox")]), "Install Firefox?");
    }

    /// A package name or a line of pacman's output that looks like a
    /// template is shown as it is: values are never read again.
    #[test]
    fn a_variable_value_is_never_rescanned() {
        let files = [
            (
                "en",
                r#"{"store.nav.discover": "Install {{name}}?", "store.app.title": "Store", "store.y": "Y"}"#,
            ),
            ("fr", r#"{"store.nav.discover": "Installer {{name}} ?"}"#),
        ];
        let value = "$t(store.app.title) {{y}}";
        assert_eq!(
            with("en", &files).t_with(KEY, &[("name", value), ("y", "no")]),
            "Install $t(store.app.title) {{y}}?"
        );
        assert_eq!(
            with("fr", &files).t_with(KEY, &[("name", "$t(x) {{y}}")]),
            "Installer $t(x) {{y}}\u{a0}?"
        );
    }

    /// A language pack may nest (`$t()`); a pack that multiplies itself
    /// past the crate's budget shows the key's path instead. Three levels
    /// of 40 make about 2 MB from a 1 KB file: past the budget, yet small
    /// enough for a run without the budget to fail rather than hang.
    #[test]
    fn a_nested_reference_past_the_budget_shows_its_key() {
        let mut pack = serde_json::Map::new();
        pack.insert("store.app.title".into(), "Sklep".into());
        pack.insert("store.menu.close".into(), "$t(store.app.title)!".into());
        let level = |n: usize| format!("store.bomb{n}");
        pack.insert(
            KEY.path().into(),
            format!("$t({}) ", level(1)).repeat(40).into(),
        );
        for n in 1..3 {
            pack.insert(level(n), format!("$t({}) ", level(n + 1)).repeat(40).into());
        }
        pack.insert(level(3), "boom".repeat(8).into());
        let pack = serde_json::Value::Object(pack).to_string();
        let en = r#"{"store.nav.discover": "Discover", "store.app.title": "Store", "store.menu.close": "Close"}"#;
        let i18n = with("pl", &[("en", en), ("pl", &pack)]);
        assert_eq!(i18n.t(KEY), KEY.path());
        assert_eq!(i18n.t_with(KEY, &[("x", "y")]), KEY.path());
        // A reasonable nesting expands.
        assert_eq!(i18n.t(keys::MENU_CLOSE), "Sklep!");
    }

    #[test]
    fn a_variable_nobody_gave_stays_visible() {
        let i18n = with(
            "en",
            &[("en", r#"{"store.nav.discover": "Install {{name}}?"}"#)],
        );
        assert_eq!(i18n.t(KEY), "Install {{name}}?");
    }

    #[test]
    fn an_unclosed_placeholder_is_plain_text() {
        let i18n = with("en", &[("en", r#"{"store.nav.discover": "{{a}} {{b"}"#)]);
        assert_eq!(i18n.t_with(KEY, &[("a", "x")]), "x {{b");
    }

    #[test]
    fn french_typography_fixes_existing_spaces_only() {
        assert_eq!(
            french_typography("Avec « X » ?"),
            "Avec «\u{a}X\u{a}»\u{a}?".replace('\u{a}', "\u{a0}")
        );
        for mark in ["?", "!", ";", ":"] {
            assert_eq!(
                french_typography(&format!("a {mark}")),
                format!("a\u{a0}{mark}")
            );
        }
        assert_eq!(french_typography("19:00 http://x"), "19:00 http://x");
        assert_eq!(french_typography("Bonjour le monde"), "Bonjour le monde");
    }

    /// The helper is typography and nothing else: a placeholder or a
    /// nesting in the text it is given comes out as written.
    #[test]
    fn french_typography_does_not_expand_placeholders_or_nesting() {
        assert_eq!(
            french_typography("Prêt ? {{x}} et $t(y) !"),
            "Prêt\u{a0}? {{x}} et $t(y)\u{a0}!"
        );
    }

    /// The repeated rule is the crate's: on texts with nothing to expand,
    /// the crate's `fill` in a French UI gives the same text.
    #[test]
    fn french_typography_is_the_rule_of_the_shared_crate() {
        let crate_rule = |text: &str| I18n::builtin_for("fr").inner.fill(text, &Args::new());
        for text in [
            "Avec « X » ?",
            "«X» : oui ; non !",
            "a ? b ! c ; d : e",
            "19:00 http://x",
            "Bonjour le monde",
            "  « ? »  ",
            "« »",
            "",
        ] {
            assert_eq!(french_typography(text), crate_rule(text), "{text:?}");
        }
    }

    #[test]
    fn french_typography_applies_to_the_final_text_of_a_french_ui_only() {
        let files = [
            ("en", r#"{"store.nav.discover": "Ready ?"}"#),
            ("fr", r#"{"store.nav.discover": "Prêt ?"}"#),
        ];
        assert_eq!(with("fr", &files).t(KEY), "Prêt\u{a0}?");
        assert_eq!(with("fr-CA", &files).t(KEY), "Prêt\u{a0}?");
        assert_eq!(with("en", &files).t(KEY), "Ready ?");
    }

    #[test]
    fn the_real_catalogs_never_show_a_key_path() {
        for tag in ["en", "fr", "fr-CA", "de"] {
            let i18n = I18n::builtin_for(tag);
            for key in keys::ALL {
                // A string with a name in it, or a count to agree with, is
                // read with its variables: the names it asks for are read
                // off its own text, so a new one needs no edit here.
                let mut bare = i18n.t(*key);
                if bare == key.path() {
                    bare = i18n.t_count(*key, 2);
                }
                let names: Vec<String> = bare
                    .split("{{")
                    .skip(1)
                    .filter_map(|rest| rest.split_once("}}").map(|(name, _)| name.to_string()))
                    .filter(|name| name != "count")
                    .collect();
                let vars: Vec<(&str, &str)> =
                    names.iter().map(|name| (name.as_str(), "x")).collect();
                let shown = [i18n.t_with(*key, &vars), i18n.t_count_with(*key, 2, &vars)];
                assert!(
                    shown.iter().any(|text| text != key.path()),
                    "{tag}: {}",
                    key.path()
                );
                // Given its variables, a string shows no placeholder.
                let filled = if shown[1] != key.path() {
                    &shown[1]
                } else {
                    &shown[0]
                };
                assert!(!filled.contains("{{"), "{tag}: {}: {filled}", key.path());
            }
        }
    }

    #[test]
    fn a_language_beyond_en_and_fr_is_read_from_the_tier_folders() {
        let dir = PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/locales"
        ));
        // `pt_BR.json` is read as `pt-BR`, and only its `store.*` keys;
        // keys missing from it come from the compiled-in English.
        let i18n = from_folder("pt-BR", &dir);
        assert_eq!(i18n.t(keys::NAV_DISCOVER), "Início");
        assert_eq!(i18n.t(keys::MENU_CLOSE), "Close");
    }
}
