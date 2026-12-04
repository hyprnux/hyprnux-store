//! Which strings of the store's Settings catalogs are Advanced.
//!
//! The Settings pages (`settings.d/hyprnux-store/*.json`) name their
//! strings as `"$store.…"` references and ship them in their own catalogs
//! (`settings.d/hyprnux-store/locales/<tag>.json`). Those catalogs have no
//! `advanced` key segments: Settings shows a string as Advanced when the
//! manifest puts it under a section or a control marked `"advanced": true`
//! (the mark of a section or a group decides for everything below it).
//! Settings ignores the mark inside an `override_map`'s `subControls`, whose
//! children are always shown, and so does this reading.
//!
//! [`Classified`] reads the manifests for that. A key used by an Advanced
//! section or control only is Advanced; any other key is Basic, a key no
//! page uses and a key used both ways included (the stricter reading).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde_json::Value;

use super::catalog::{self, NAMESPACE};
use super::language::{checkout_tree, Scope};

/// Where the store's pages are installed.
const SYSTEM_DIR: &str = "/usr/share/hyprnux/settings.d/hyprnux-store";

/// The manifest field that marks a section or a control Advanced.
const ADVANCED: &str = "advanced";
/// The control whose sub-controls Settings always shows.
const OVERRIDE_MAP: &str = "override_map";
const SUB_CONTROLS: &str = "subControls";

/// The catalog keys the manifests use, split by who sees them.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Classified {
    advanced: BTreeSet<String>,
    basic: BTreeSet<String>,
}

impl Classified {
    /// Adds the keys of one manifest; `Err` when it is not a JSON object.
    pub fn add_manifest(&mut self, json: &str) -> Result<(), String> {
        let root: Value = serde_json::from_str(json).map_err(|why| why.to_string())?;
        if !root.is_object() {
            return Err("the manifest must hold a JSON object".to_string());
        }
        self.walk(&root, false, true);
        Ok(())
    }

    /// `marks` is false below an `override_map`'s `subControls`, where an
    /// `advanced` mark does not hide anything.
    fn walk(&mut self, value: &Value, advanced: bool, marks: bool) {
        match value {
            Value::String(text) => {
                let Some(key) = reference(text) else { return };
                if advanced {
                    self.advanced.insert(key.to_string());
                } else {
                    self.basic.insert(key.to_string());
                }
            }
            Value::Object(map) => {
                let advanced = advanced || (marks && map.get(ADVANCED) == Some(&Value::Bool(true)));
                let override_map = map.get("type").and_then(Value::as_str) == Some(OVERRIDE_MAP);
                for (field, child) in map {
                    let marks = marks && !(override_map && field == SUB_CONTROLS);
                    self.walk(child, advanced, marks);
                }
            }
            Value::Array(items) => {
                for item in items {
                    self.walk(item, advanced, marks);
                }
            }
            _ => {}
        }
    }

    /// Whether `key`, a logical key, is shown as Advanced.
    pub fn is_advanced(&self, key: &str) -> bool {
        self.advanced.contains(key) && !self.basic.contains(key)
    }
}

/// The catalog key a manifest string refers to (`"$store.sources.name"`).
fn reference(text: &str) -> Option<&str> {
    let key = text.strip_prefix('$')?;
    let rest = key.strip_prefix(NAMESPACE)?.strip_prefix('.')?;
    (!rest.is_empty()).then_some(key)
}

/// `text` with every `$t(key)` reference blanked out: a nested key is
/// checked where it is defined, and its path is not wording.
pub fn without_nesting(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("$t(") {
        let Some(end) = rest[start..].find(')') else {
            break;
        };
        out.push_str(&rest[..start]);
        out.push(' ');
        rest = &rest[start + end + 1..];
    }
    out.push_str(rest);
    out
}

/// The folder of the store's Settings pages: this package's own in a source
/// checkout (a debug build outside an installation, never for root, see
/// [`Scope::dev_checkout`]), else the installed one. `None` when neither
/// exists.
pub fn pages_dir(scope: &Scope) -> Option<PathBuf> {
    checkout_tree("settings.d/hyprnux-store")
        .and_then(|dev| scope.dev_checkout(dev))
        .or_else(|| Some(PathBuf::from(SYSTEM_DIR)))
        .filter(|dir| dir.is_dir())
}

/// The manifests of a pages folder: its `*.json` files, by file name (the
/// catalogs are in its `locales/` folder).
pub fn manifest_files(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_file() && path.extension().and_then(|e| e.to_str()) == Some("json"))
        .collect();
    files.sort();
    files
}

/// The language files of a pages folder.
pub fn catalog_files(dir: &Path) -> Vec<(String, PathBuf)> {
    catalog::language_files(&dir.join("locales"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn classify(manifest: &str) -> Classified {
        let mut classified = Classified::default();
        classified.add_manifest(manifest).unwrap();
        classified
    }

    #[test]
    fn a_control_or_section_marked_advanced_makes_its_strings_advanced() {
        let classified = classify(
            r#"{
                "name": "$store.page.name",
                "sections": [
                    { "title": "$store.page.basic", "controls": [
                        { "type": "toggle", "label": "$store.page.plain" },
                        { "type": "toggle", "advanced": true,
                          "label": "$store.page.control",
                          "options": [{ "label": "$store.page.control_option" }] }
                    ] },
                    { "title": "$store.page.section", "advanced": true, "controls": [
                        { "type": "group", "label": "$store.page.child",
                          "controls": [{ "label": "$store.page.grandchild", "advanced": false }] }
                    ] }
                ]
            }"#,
        );
        for key in [
            "store.page.control",
            "store.page.control_option",
            "store.page.section",
            "store.page.child",
            "store.page.grandchild",
        ] {
            assert!(classified.is_advanced(key), "{key}");
        }
        for key in [
            "store.page.name",
            "store.page.basic",
            "store.page.plain",
            "store.page.unused",
        ] {
            assert!(!classified.is_advanced(key), "{key}");
        }
    }

    #[test]
    fn an_advanced_mark_inside_an_override_maps_sub_controls_is_ignored() {
        let mut classified = Classified::default();
        classified
            .add_manifest(
                r#"{ "sections": [{ "controls": [
                    { "type": "override_map", "label": "$store.page.map",
                      "subControls": [{ "label": "$store.page.sub", "advanced": true }] },
                    { "type": "override_map", "advanced": true, "label": "$store.page.hidden",
                      "subControls": [{ "label": "$store.page.hiddenSub" }] }
                ] }] }"#,
            )
            .unwrap();
        assert!(!classified.is_advanced("store.page.sub"));
        assert!(classified.is_advanced("store.page.hidden"));
        assert!(classified.is_advanced("store.page.hiddenSub"));
    }

    #[test]
    fn a_key_used_in_basic_too_is_basic() {
        let classified = classify(
            r#"{ "sections": [{ "controls": [
                { "label": "$store.page.shared", "advanced": true },
                { "label": "$store.page.shared" }
            ] }] }"#,
        );
        assert!(!classified.is_advanced("store.page.shared"));
    }

    #[test]
    fn only_store_references_count() {
        let classified = classify(
            r#"{ "advanced": true, "a": "$other.key", "b": "store.x", "c": "$store.", "d": "$store.y" }"#,
        );
        assert_eq!(classified.advanced.len(), 1);
        assert!(classified.is_advanced("store.y"));
    }

    #[test]
    fn a_manifest_that_is_not_an_object_is_refused() {
        let mut classified = Classified::default();
        assert!(classified.add_manifest("[]").is_err());
        assert!(classified.add_manifest("{").is_err());
    }

    #[test]
    fn nested_references_are_blanked_out() {
        assert_eq!(without_nesting("$t(store.a.package)").trim(), "");
        assert_eq!(without_nesting("x $t(store.a) y $t(store.b)"), "x   y  ");
        assert_eq!(without_nesting("plain"), "plain");
        assert_eq!(without_nesting("$t(open"), "$t(open");
    }

    #[test]
    fn the_checkouts_pages_are_found() {
        let dir =
            pages_dir(&Scope::test_user()).expect("the checkout keeps settings.d/hyprnux-store");
        assert!(manifest_files(&dir).len() >= 2);
        let tags: Vec<String> = catalog_files(&dir)
            .into_iter()
            .map(|(tag, _)| tag)
            .collect();
        assert!(tags.contains(&"en".to_string()) && tags.contains(&"fr".to_string()));
    }

    /// The real pages mark the build-script toggle and the updates' metered
    /// and "Update everything" toggles as Advanced, and nothing else of the
    /// store's keys: who Flatpak apps are installed for is Basic's.
    #[test]
    fn the_real_manifests_have_their_advanced_keys() {
        let mut classified = Classified::default();
        for path in manifest_files(&pages_dir(&Scope::test_user()).unwrap()) {
            let text = std::fs::read_to_string(&path).unwrap();
            classified.add_manifest(&text).unwrap();
        }
        assert!(!classified.is_advanced("store.sources.flatpakScope.label"));
        assert!(!classified.is_advanced("store.sources.flatpakScope.options.user"));
        assert!(!classified.is_advanced("store.sources.flatpakScope.options.system"));
        // Why a standard account's switch is greyed: outside Advanced.
        assert!(classified
            .basic
            .contains("store.sources.flatpakScope.adminReason"));
        assert!(!classified.is_advanced("store.sources.flatpakScope.adminReason"));
        assert!(classified.is_advanced("store.sources.aurShowBuildScript.label"));
        assert!(!classified.is_advanced("store.sources.flatpakEnabled.label"));
        assert!(!classified.is_advanced("store.updates.updatesMode.label"));
        assert!(!classified.is_advanced("store.updates.updatesTime.label"));
        assert!(classified.is_advanced("store.updates.updatesOnMetered.label"));
        assert!(classified.is_advanced("store.updates.updatesIncludeApps.label"));
    }
}
