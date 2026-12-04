use serde_json::{json, Value};

use super::*;

const SHA_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const SHA_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

/// A record of one node, `foo` 1.0-1, which builds `foo` and `foo-docs`
/// and exported `foo`'s file.
pub(crate) fn record_json() -> Value {
    json!({
        "uid": 1000,
        "time": 1_790_000_000u64,
        "nodes": [{
            "base": "foo",
            "version": "1.0-1",
            "pkgnames": ["foo", "foo-docs"],
            "network": false,
            "recipe": [
                {"name": "PKGBUILD", "sha256": SHA_A},
                {"name": "foo.install", "sha256": SHA_B},
            ],
            "packages": [{
                "file": "foo-1.0-1-x86_64.pkg.tar.zst",
                "name": "foo",
                "sha256": SHA_A,
                "size": 10,
                "install": "foo.install",
            }],
        }],
    })
}

fn parse(value: &Value) -> Result<BuildRecord, RecordError> {
    BuildRecord::parse(&serde_json::to_vec(value).unwrap())
}

#[test]
fn a_record_reads_and_finds_its_files() {
    let record = parse(&record_json()).unwrap();
    assert_eq!(record.uid, 1000);
    let file: PackageFileName = "foo-1.0-1-x86_64.pkg.tar.zst".parse().unwrap();
    let (node, package) = record.package(&file).unwrap();
    assert_eq!(node.base.as_str(), "foo");
    assert_eq!(package.name.as_str(), "foo");
    assert_eq!(package.sha256.to_hex(), SHA_A);
    assert_eq!(record.files().collect::<Vec<_>>(), [&file]);
    let other: PackageFileName = "bar-1.0-1-x86_64.pkg.tar.zst".parse().unwrap();
    assert!(record.package(&other).is_none());
}

#[test]
fn a_record_is_closed_json() {
    // An unknown key at each level.
    let mut value = record_json();
    value["extra"] = json!(1);
    assert_eq!(parse(&value), Err(RecordError::Unreadable));
    let mut value = record_json();
    value["nodes"][0]["extra"] = json!(1);
    assert_eq!(parse(&value), Err(RecordError::Unreadable));
    let mut value = record_json();
    value["nodes"][0]["packages"][0]["extra"] = json!(1);
    assert_eq!(parse(&value), Err(RecordError::Unreadable));
    let mut value = record_json();
    value["nodes"][0]["recipe"][0]["extra"] = json!(1);
    assert_eq!(parse(&value), Err(RecordError::Unreadable));
    // A package's install script is said, `null` included.
    let mut value = record_json();
    value["nodes"][0]["packages"][0]
        .as_object_mut()
        .unwrap()
        .remove("install");
    assert_eq!(parse(&value), Err(RecordError::Unreadable));
    let mut value = record_json();
    value["nodes"][0]["packages"][0]["install"] = json!(null);
    assert!(parse(&value).is_ok());
    // A digest that is not 64 lowercase hex digits, a file name with a
    // slash, a base with a dot first, no node, no recipe file.
    for (pointer, bad) in [
        ("/nodes/0/packages/0/sha256", json!(SHA_A.to_uppercase())),
        (
            "/nodes/0/packages/0/file",
            json!("../foo-1.0-1-x86_64.pkg.tar.zst"),
        ),
        ("/nodes/0/base", json!(".foo")),
        ("/nodes", json!([])),
        ("/nodes/0/recipe", json!([])),
        ("/uid", json!(-1)),
    ] {
        let mut value = record_json();
        *value.pointer_mut(pointer).unwrap() = bad;
        assert_eq!(parse(&value), Err(RecordError::Unreadable), "{pointer}");
    }
    assert_eq!(BuildRecord::parse(b"{"), Err(RecordError::Unreadable));
}

#[test]
fn an_oversized_record_refuses_before_it_is_read() {
    let mut bytes = serde_json::to_vec(&record_json()).unwrap();
    bytes.resize(RECORD_MAX_BYTES as usize + 1, b' ');
    assert_eq!(BuildRecord::parse(&bytes), Err(RecordError::TooLarge));
    bytes.truncate(RECORD_MAX_BYTES as usize);
    assert!(BuildRecord::parse(&bytes).is_ok());
}

#[test]
fn a_file_or_a_name_twice_or_a_name_the_node_does_not_build_refuses() {
    let package = record_json()["nodes"][0]["packages"][0].clone();
    // The same file twice.
    let mut value = record_json();
    let mut again = package.clone();
    again["name"] = json!("foo-docs");
    value["nodes"][0]["packages"] = json!([package.clone(), again]);
    assert_eq!(parse(&value), Err(RecordError::Inconsistent));
    // The same name twice.
    let mut value = record_json();
    let mut again = package.clone();
    again["file"] = json!("foo-1.0-1-any.pkg.tar.zst");
    value["nodes"][0]["packages"] = json!([package.clone(), again]);
    assert_eq!(parse(&value), Err(RecordError::Inconsistent));
    // A name its node does not build.
    let mut value = record_json();
    value["nodes"][0]["packages"][0]["name"] = json!("bar");
    assert_eq!(parse(&value), Err(RecordError::Inconsistent));
    // The same file in two nodes.
    let mut value = record_json();
    let mut node = value["nodes"][0].clone();
    node["base"] = json!("foo2");
    value["nodes"] = json!([value["nodes"][0].clone(), node]);
    assert_eq!(parse(&value), Err(RecordError::Inconsistent));
}
