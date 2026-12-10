//! The key table against what it must agree with: the Settings pages of the
//! store, the shared policy vectors, and the schema reader's own rules.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use serde_json::Value;

use super::*;
use crate::backend::SystemRoot;
use crate::config::StoreConfig;

/// Pages shipped with the store that only show live state and write no
/// config file; the other pages all edit `store.json`.
const LIVE_ONLY_PAGES: &[&str] = &["repositories.json"];

/// Technical pages: they only declare a provider. They are no page of the
/// app (`"technical": true`), so they have no name, icon, category, order or
/// section, no text, and write no config file.
const TECHNICAL_PAGES: &[&str] = &["activation.json"];

fn pages() -> Vec<(String, Value)> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("settings.d/hyprnux-store");
    let mut pages: Vec<_> = fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .map(|path| {
            let page = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            (
                path.file_name().unwrap().to_string_lossy().into_owned(),
                page,
            )
        })
        .collect();
    pages.sort_by(|a, b| a.0.cmp(&b.0));
    assert!(!pages.is_empty(), "no page in {}", dir.display());
    pages
}

/// The lock type of a control, as Settings documents it ("Administrator
/// locks" in its manifest schema); `None` for what cannot be locked.
fn lock_type(control: &Value) -> Option<LeafType> {
    let kind = control["type"].as_str().expect("a control type");
    // A live value or list is not a config key.
    if control.get("source").is_some() {
        return None;
    }
    Some(match kind {
        "toggle" => LeafType::Bool,
        "slider" | "number" => LeafType::Number,
        "text" | "password" | "time" | "color" | "keybind" => LeafType::String,
        "dropdown" | "segmented" => options_type(control),
        "list" | "widget_layout" => LeafType::StringArray,
        "info"
        | "qr"
        | "link"
        | "action"
        | "image_import"
        | "override_map"
        | "display_arrangement"
        | "group"
        | "page"
        | "image" => return None,
        other => panic!("control type {other}: say whether Settings can lock it"),
    })
}

fn options_type(control: &Value) -> LeafType {
    let values: Vec<&Value> = control["options"]
        .as_array()
        .expect("options")
        .iter()
        .map(|option| &option["value"])
        .collect();
    assert!(!values.is_empty());
    if values.iter().all(|v| v.is_string()) {
        LeafType::String
    } else if values.iter().all(|v| v.is_boolean()) {
        LeafType::Bool
    } else if values.iter().all(|v| v.is_number()) {
        LeafType::Number
    } else {
        panic!("options of mixed types: {control}")
    }
}

/// Every keyed, lockable control of a page: full key, lock type and the
/// manifest's `default`.
fn collect(
    node: &Value,
    config_path: Option<&str>,
    out: &mut Vec<(String, LeafType, Option<Value>)>,
) {
    for list in ["sections", "controls"] {
        for child in node[list].as_array().into_iter().flatten() {
            if list == "controls" {
                if let (Some(key), Some(leaf)) = (child["key"].as_str(), lock_type(child)) {
                    let full = match config_path {
                        Some(path) => format!("{path}.{key}"),
                        None => key.to_owned(),
                    };
                    out.push((full, leaf, child.get("default").cloned()));
                }
            }
            collect(child, config_path, out);
        }
    }
}

fn manifest_keys() -> Vec<(String, LeafType, Option<Value>)> {
    let mut out = Vec::new();
    for (_, page) in pages() {
        collect(&page, page["configPath"].as_str(), &mut out);
    }
    out
}

#[test]
fn the_table_is_the_union_the_settings_pages_define() {
    let from_pages: BTreeMap<String, LeafType> = manifest_keys()
        .into_iter()
        .map(|(key, leaf, _)| (key, leaf))
        .collect();
    let compiled: BTreeMap<String, LeafType> = KEYS
        .iter()
        .map(|(key, leaf)| ((*key).to_owned(), *leaf))
        .collect();
    assert_eq!(compiled, from_pages);
}

#[test]
fn every_page_asks_for_the_stores_lock_files_and_its_own_file() {
    let wanted: Vec<String> = SystemRoot::sandbox("/")
        .unwrap()
        .store_lock_files()
        .iter()
        .map(|path| path.to_str().unwrap().to_owned())
        .collect();
    for (name, page) in pages() {
        if LIVE_ONLY_PAGES.contains(&name.as_str()) || TECHNICAL_PAGES.contains(&name.as_str()) {
            for field in ["configFile", "configPath", "policyFile"] {
                assert!(page.get(field).is_none(), "{name} has a {field}");
            }
            let mut keys = Vec::new();
            collect(&page, None, &mut keys);
            assert!(keys.is_empty(), "{name} edits {keys:?}");
            continue;
        }
        let policy: Vec<&str> = page["policyFile"]
            .as_array()
            .unwrap_or_else(|| panic!("{name} has no policyFile"))
            .iter()
            .map(|file| file.as_str().unwrap())
            .collect();
        assert_eq!(policy, wanted, "{name}");
        assert_eq!(page["configFile"], "~/.config/hyprnux/store.json", "{name}");
    }
}

/// Every string of `value`.
fn strings<'a>(value: &'a Value, out: &mut Vec<&'a str>) {
    match value {
        Value::String(text) => out.push(text),
        Value::Array(items) => items.iter().for_each(|item| strings(item, out)),
        Value::Object(map) => map.values().for_each(|item| strings(item, out)),
        _ => {}
    }
}

#[test]
fn a_technical_page_declares_a_provider_and_has_no_section_and_no_text() {
    let mut seen = 0;
    for (name, page) in pages() {
        if !TECHNICAL_PAGES.contains(&name.as_str()) {
            // Only a technical page says so.
            assert!(page.get("technical").is_none(), "{name} is technical");
            continue;
        }
        seen += 1;
        assert_eq!(page["technical"], true, "{name}");
        assert!(page["id"].is_string(), "{name} has no id");
        for field in [
            "name",
            "icon",
            "category",
            "order",
            "sections",
            "configFile",
            "configPath",
            "policyFile",
            "actions",
        ] {
            assert!(page.get(field).is_none(), "{name} has a {field}");
        }
        assert!(
            page["providers"].as_object().is_some_and(|p| !p.is_empty()),
            "{name} declares no provider"
        );
        // Nothing of it is translated: no text key.
        let mut found = Vec::new();
        strings(&page, &mut found);
        let keys: Vec<&&str> = found
            .iter()
            .filter(|text| text.starts_with('$') && **text != "$schema")
            .collect();
        assert!(keys.is_empty(), "{name}: {keys:?}");
    }
    assert_eq!(seen, TECHNICAL_PAGES.len(), "a technical page is missing");
}

#[test]
fn the_pages_defaults_are_the_stores_defaults() {
    let json = serde_json::to_value(StoreConfig::default()).unwrap();
    let mut checked = 0;
    for (key, _, default) in manifest_keys() {
        let Some(default) = default else { continue };
        let ours = key
            .split('.')
            .try_fold(&json, |node, part| node.get(part))
            .unwrap_or_else(|| panic!("{key} is not in StoreConfig"));
        assert_eq!(*ours, default, "{key}");
        checked += 1;
    }
    assert_eq!(checked, KEYS.len(), "every key has a default in its page");
}

#[test]
fn the_table_is_the_shared_vectors_store_schema() {
    let index: Value =
        serde_json::from_slice(&fs::read(hyprnux_policy::test_data::VECTORS_INDEX).unwrap())
            .unwrap();
    let vectors: BTreeMap<String, String> = index["schemas"]["store"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(key, leaf)| (key.clone(), leaf.as_str().unwrap().to_owned()))
        .collect();
    let compiled: BTreeMap<String, String> = KEYS
        .iter()
        .map(|(key, leaf)| ((*key).to_owned(), leaf.name().to_owned()))
        .collect();
    assert_eq!(compiled, vectors);
}

#[test]
fn the_table_builds_a_schema_that_knows_each_key() {
    let schema = lock_schema();
    for (key, leaf) in KEYS {
        assert_eq!(schema.leaf(key), Some(leaf), "{key}");
        assert_eq!(known_key(key), Some(key));
    }
    assert_eq!(known_key("sources.aur"), None);
    assert_eq!(known_key("sources.dnf.enabled"), None);
}
