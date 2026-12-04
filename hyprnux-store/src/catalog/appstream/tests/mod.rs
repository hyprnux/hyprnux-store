//! The AppStream reader's tests, one file per module of the reader, over
//! the helpers below.

mod component;
mod document;
mod icon;
mod input;
mod rich;

use std::fs;

use super::*;
use crate::catalog::{Lang, Localized};
use crate::test_support::{catalog_root, fixtures_dir};

fn lang(text: &str) -> Lang {
    text.parse().unwrap()
}

/// The untranslated value (`C`), or `en` without one: what a language
/// with no translation sees (`zxx`, "no linguistic content").
fn untranslated<T>(field: &Localized<T>) -> &T {
    field.get(&lang("zxx")).unwrap()
}

fn read(bytes: &[u8]) -> Result<Collection, CollectionError> {
    parse(bytes, &Origin::default())
}

fn ok(xml: &str) -> Collection {
    read(xml.as_bytes()).unwrap()
}

/// A collection of `components`.
fn doc(components: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n\
         <components version=\"1.0\" origin=\"hyprnux-fixture\">\n{components}</components>\n"
    )
}

/// A collection of one component with a valid id, then `body`.
fn one(body: &str) -> String {
    doc(&format!(
        "<component type=\"desktop-application\">\
         <id>org.hyprnux.fixture.Test</id>{body}</component>\n"
    ))
}

/// The one component of `xml`, which must be kept.
fn only(xml: &str) -> (Component, Collection) {
    let mut collection = ok(xml);
    assert_eq!(collection.components.len(), 1, "{collection:?}");
    (collection.components.remove(0), collection)
}

/// Why the one component of `xml` is skipped.
fn skip_reason(xml: &str) -> SkipReason {
    let collection = ok(xml);
    assert!(collection.components.is_empty(), "{collection:?}");
    match collection.skipped.as_slice() {
        [(reason, 1)] => *reason,
        other => panic!("{other:?}"),
    }
}

fn hostile(name: &str) -> Vec<u8> {
    fs::read(fixtures_dir().join("catalog/handmade/hostile").join(name)).unwrap()
}

fn arch(repo: &str) -> Collection {
    let path = catalog_root()
        .swcatalog_xml_dir()
        .join(format!("{repo}.xml.gz"));
    read(&fs::read(path).unwrap()).unwrap()
}

fn find<'a>(collection: &'a Collection, id: &str) -> &'a Component {
    collection
        .components
        .iter()
        .find(|component| component.id.as_str() == id)
        .unwrap_or_else(|| panic!("no {id}"))
}

/// `count` copies of `item`.
fn many(item: &str, count: usize) -> String {
    item.repeat(count)
}
