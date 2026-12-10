//! The technical page that declares this provider
//! (`settings.d/hyprnux-store/activation.json`) holds what the program is:
//! its actions, its class for each, the one folder it may write. It is no
//! page of the app: it has no section and no text. The tests are skipped
//! when the page is not beside the crate (a copy of the crate alone).

use std::path::PathBuf;

use serde_json::{json, Value};

use super::*;

fn page() -> Option<Value> {
    let path: PathBuf = [
        env!("CARGO_MANIFEST_DIR"),
        "..",
        "settings.d",
        "hyprnux-store",
        "activation.json",
    ]
    .iter()
    .collect();
    let text = std::fs::read_to_string(path).ok()?;
    Some(serde_json::from_str(&text).expect("the page is JSON"))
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
fn the_page_declares_the_provider_as_this_program_is() {
    let Some(page) = page() else { return };
    assert_eq!(page["schemaVersion"], 1);
    assert_eq!(
        page["requires"],
        json!(["exports@1", "live-source@1", "providers@1"])
    );
    assert_eq!(page["app"], "org.hyprnux.store");
    assert_eq!(page["id"], "activation");
    assert_eq!(page["technical"], true);
    let provider = &page["providers"]["activation"];
    assert_eq!(page["providers"].as_object().unwrap().len(), 1);
    assert_eq!(
        provider["exec"],
        "/usr/lib/hyprnux-store-settings/settings-provider"
    );
    assert_eq!(provider["protocol"], 1);
    // The provider is exported by its id, at its protocol version.
    assert_eq!(page["exports"], json!({"provider:activation": 1}));
    assert_eq!(provider["sha256"], "0".repeat(64));
    let actions: Vec<(&str, &str)> = provider["live"]["actions"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(action, class)| (action.as_str(), class.as_str().unwrap()))
        .collect();
    let mut declared = ACTIONS.to_vec();
    declared.sort_unstable();
    assert_eq!(actions, declared);
    // The one folder the program writes, as `watch` and the sandbox name it,
    // and nothing else: the entries are under `/usr`, read-only already.
    assert_eq!(provider["live"]["access"], json!({"write": [WATCH]}));
}

#[test]
fn the_page_is_technical_and_has_no_section_and_no_text() {
    let Some(page) = page() else { return };
    // A technical page is no page of the app: none of what a page shows.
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
        assert!(page.get(field).is_none(), "{field}");
    }
    // No text key: nothing of it is translated.
    let mut found = Vec::new();
    strings(&page, &mut found);
    let keys: Vec<&&str> = found
        .iter()
        .filter(|text| text.starts_with('$') && **text != "$schema")
        .collect();
    assert!(keys.is_empty(), "{keys:?}");
}

#[test]
fn the_program_has_the_name_the_page_runs() {
    let manifest = include_str!("../Cargo.toml");
    assert!(manifest.contains("name = \"settings-provider\""));
}
