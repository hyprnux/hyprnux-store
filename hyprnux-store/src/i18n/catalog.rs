//! Which catalog files the store reads. The format (i18next JSON v4,
//! nested or dotted keys) and the merged table are the shared crate's
//! [`Catalog`].
//!
//! `en` and `fr` are compiled in, so the store speaks both on a machine with
//! nothing else installed, and they can never be overridden. Any other
//! language is a plain `<tag>.json` file read at startup, with no rebuild,
//! from the same three folders as Settings' whole-language files (the first
//! folder that has the tag wins, a language is never merged across folders):
//!
//! | Tier | Folder |
//! |------|--------|
//! | Dev | `locales/` of this package, in a source checkout |
//! | System | `/usr/share/hyprnux/locales/` |
//! | User | `$XDG_CONFIG_HOME/hyprnux/locales/` |
//!
//! A root run reads the system folder only ([`Scope`]). Those folders also
//! hold other apps' strings, so only the `store.*` keys of a file are read.
//! A file is found by its canonical tag: `pt_BR.json` serves a `pt-BR`
//! UI, `zh-Hans.json` a `zh-CN` one.

use std::path::{Path, PathBuf};

use hyprnux_i18n::catalog::Precedence;
use hyprnux_i18n::locale::{canonical, parse_tag};
use hyprnux_i18n::{Catalog, Locale};
use serde_json::{Map, Value};

use super::language::{checkout_tree, Scope};

/// The namespace every key of this app lives in.
pub const NAMESPACE: &str = "store";

/// The compiled-in catalogs: `(tag, JSON)`.
pub const BUILTIN: [(&str, &str); 2] = [
    ("en", include_str!("../../locales/en.json")),
    ("fr", include_str!("../../locales/fr.json")),
];

/// Where a compiled-in catalog comes from, in messages.
pub fn builtin_source(tag: &str) -> String {
    format!("<built-in>/{tag}.json")
}

/// Only the compiled-in languages.
pub fn builtin() -> Catalog {
    let mut catalog = Catalog::default();
    catalog.set_precedence(Precedence(0));
    for (tag, json) in BUILTIN {
        catalog.add_json(builtin_source(tag), tag, json, true);
    }
    catalog
}

/// The compiled-in languages, plus the files of `chain`'s other locales
/// found in `dirs` (first folder wins; folder `i` loads under precedence
/// `i + 1`). Only the locales of the chain are read: the folders also hold
/// languages nobody asked for.
pub fn load(chain: &[Locale], dirs: &[PathBuf]) -> Catalog {
    let mut catalog = builtin();
    for locale in chain {
        let tag = canonical(locale).to_string();
        if catalog.table(&tag).is_some() {
            continue;
        }
        let found = dirs.iter().enumerate().find_map(|(rank, dir)| {
            let (_, path) = language_files(dir)
                .into_iter()
                .find(|(file_tag, _)| *file_tag == tag)?;
            Some((rank, path))
        });
        let Some((rank, path)) = found else {
            continue;
        };
        if let Some(text) = read_language_file(&path) {
            let rank = u8::try_from(rank + 1).unwrap_or(u8::MAX);
            catalog.set_precedence(Precedence(rank));
            catalog.add_json(path.display().to_string(), &tag, &text, false);
        }
    }
    catalog
}

/// The three tiers `scope` may read, most specific first (see the module
/// docs). The dev tier exists only in a source checkout, and never for
/// root; the user tier only when the user's config folder may be read.
pub fn tier_dirs(scope: &Scope) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(dev) = dev_dir(scope) {
        dirs.push(dev);
    }
    dirs.push(PathBuf::from("/usr/share/hyprnux/locales"));
    if let Some(home) = scope.config_home() {
        dirs.push(home.join("hyprnux/locales"));
    }
    dirs
}

/// This package's own `locales/`, when running from the source checkout
/// (see [`Scope::dev_checkout`]).
pub fn dev_dir(scope: &Scope) -> Option<PathBuf> {
    scope.dev_checkout(dev_path()?).filter(|dir| dir.is_dir())
}

/// Where this package's own `locales/` is in the source checkout, whether
/// or not this run may read it; `None` in a release build, which has no
/// checkout (see [`checkout_tree`]).
pub fn dev_path() -> Option<PathBuf> {
    checkout_tree("locales")
}

/// The `<tag>.json` files of `dir` with a valid tag, by canonical tag,
/// sorted by file name. `pt_BR.json` and `PT-br.json` both read as `pt-BR`.
pub fn language_files(dir: &Path) -> Vec<(String, PathBuf)> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<(String, PathBuf)> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().and_then(|e| e.to_str()) == Some("json"))
        .filter_map(|path| {
            let locale = parse_tag(path.file_stem()?.to_str()?)?;
            Some((canonical(&locale).to_string(), path))
        })
        .collect();
    files.sort_by(|a, b| a.1.cmp(&b.1));
    files
}

/// The `store.*` part of a catalog file shared with other apps: the
/// top-level `store` object and every top-level `store.…` key. `None` when
/// `text` is not a JSON object (the caller decides whether that is
/// reported).
pub fn store_entries(text: &str) -> Option<Map<String, Value>> {
    let Ok(Value::Object(root)) = serde_json::from_str::<Value>(text) else {
        return None;
    };
    let prefix = format!("{NAMESPACE}.");
    Some(
        root.into_iter()
            .filter(|(key, _)| key == NAMESPACE || key.starts_with(&prefix))
            .collect(),
    )
}

/// The `store.*` strings of a language file; an unreadable file is reported
/// and skipped.
fn read_language_file(path: &Path) -> Option<String> {
    let report = |why: &dyn std::fmt::Display| {
        eprintln!("hyprnux-store: ignoring {}: {why}", path.display());
    };
    let text = std::fs::read_to_string(path)
        .inspect_err(|why| report(why))
        .ok()?;
    let Some(entries) = store_entries(&text) else {
        report(&"not a JSON object");
        return None;
    };
    Some(Value::Object(entries).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::Scratch;

    fn tag(text: &str) -> Locale {
        parse_tag(text).unwrap_or_else(|| panic!("{text} is a tag"))
    }

    fn chain(tags: &[&str]) -> Vec<Locale> {
        tags.iter().map(|t| tag(t)).collect()
    }

    #[test]
    fn nested_and_dotted_keys_read_the_same() {
        let mut catalog = Catalog::default();
        catalog.add_json(
            "a".into(),
            "en",
            r#"{"store": {"home": {"title": "Home"}}}"#,
            true,
        );
        catalog.add_json("b".into(), "fr", r#"{"store.home.title": "Accueil"}"#, true);
        assert_eq!(catalog.get("en", "store.home.title"), Some("Home"));
        assert_eq!(catalog.get("fr", "store.home.title"), Some("Accueil"));
    }

    /// One definition is kept, the other recorded: the checker reports it
    /// as `duplicate-key`.
    #[test]
    fn a_key_defined_twice_is_a_duplicate_key() {
        let mut catalog = Catalog::default();
        catalog.add_json("f".into(), "en", r#"{"a.b": "x", "a": {"b": "y"}}"#, true);
        // Which one comes first is the JSON map's order, not the file's.
        assert!(matches!(catalog.get("en", "a.b"), Some("x" | "y")));
        assert_eq!(catalog.duplicates().len(), 1);
    }

    #[test]
    fn the_built_in_catalogs_are_valid_and_cover_en_and_fr() {
        let catalog = builtin();
        assert!(catalog.problems().is_empty(), "{:?}", catalog.problems());
        assert!(catalog.duplicates().is_empty());
        assert!(catalog.table("en").is_some_and(|t| !t.is_empty()));
        assert!(catalog.table("fr").is_some_and(|t| !t.is_empty()));
        assert!(catalog.table("de").is_none());
    }

    #[test]
    fn the_dev_folder_is_this_packages_locales() {
        let dev =
            dev_dir(&Scope::test_user()).expect("the checkout keeps locales/ next to Cargo.toml");
        assert!(dev.join("en.json").is_file());
        assert!(dev.join("fr.json").is_file());
        assert_eq!(dev_dir(&Scope::new(0, None)), None, "never for root");
    }

    #[test]
    fn root_tiers_are_the_system_folder_only() {
        let scratch = Scratch::new("i18n-root-tiers");
        let home = scratch.path().to_path_buf();
        assert_eq!(
            tier_dirs(&Scope::new(0, Some(home.clone()))),
            [PathBuf::from("/usr/share/hyprnux/locales")]
        );
        let me = rustix::process::geteuid().as_raw();
        let dirs = tier_dirs(&Scope::new(me, Some(home.clone())));
        assert_eq!(dirs.last(), Some(&home.join("hyprnux/locales")));
        assert_eq!(dirs.len(), 3, "{dirs:?}");
    }

    #[test]
    fn file_names_are_read_as_canonical_tags() {
        let files = language_files(&dev_dir(&Scope::test_user()).unwrap());
        let tags: Vec<&str> = files.iter().map(|(tag, _)| tag.as_str()).collect();
        assert!(tags.contains(&"en") && tags.contains(&"fr"), "{tags:?}");
        assert!(language_files(Path::new("/nonexistent/hyprnux-store")).is_empty());
        let scratch = Scratch::new("i18n-file-tags");
        for name in ["pt_BR.json", "zh-Hans.json", "C.json", "notes.txt"] {
            std::fs::write(scratch.path().join(name), "{}").unwrap();
        }
        let tags: Vec<String> = language_files(scratch.path())
            .into_iter()
            .map(|(tag, _)| tag)
            .collect();
        assert_eq!(tags, ["pt-BR", "zh"]);
    }

    /// A folder under `tests/fixtures/`.
    fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(name)
    }

    #[test]
    fn built_in_languages_are_never_replaced_by_a_file() {
        // This folder's fr.json says something else than the compiled one:
        // it must be ignored.
        let dirs = [fixture("locales-override")];
        assert!(dirs[0].join("fr.json").is_file());
        let loaded = load(&chain(&["fr", "en"]), &dirs);
        assert_eq!(loaded.get("fr", "store.nav.discover"), Some("Découvrir"));
        assert_eq!(loaded.files().len(), BUILTIN.len());
    }

    #[test]
    fn a_language_that_is_not_in_the_chain_is_not_read() {
        // The folder does hold de.json: only the chain decides what is read.
        let dirs = [fixture("locales")];
        let without = load(&chain(&["en"]), &dirs);
        assert!(without.table("de").is_none());
        let with = load(&chain(&["de", "en"]), &dirs);
        assert!(with.table("de").is_some());
        // Only its `store.*` keys.
        let pt = load(&chain(&["pt-BR", "en"]), &dirs);
        let table = pt.table("pt-BR").expect("pt_BR.json is read");
        assert!(table.keys().all(|key| key.starts_with("store.")));
    }

    #[test]
    fn only_the_store_part_of_a_shared_file_is_kept() {
        let text =
            r#"{"settings": {"a": "x"}, "store": {"b": "y"}, "store.c": "z", "storex": "w"}"#;
        let kept = Value::Object(store_entries(text).unwrap());
        assert_eq!(
            kept,
            serde_json::json!({"store": {"b": "y"}, "store.c": "z"})
        );
        assert_eq!(store_entries("[]"), None);
        assert_eq!(store_entries("{"), None);
    }
}
