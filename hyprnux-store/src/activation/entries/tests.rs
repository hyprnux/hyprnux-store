//! The activation entries' tests: the grammar of each field, the checks on
//! the folder and its files, and the rule an entry's package is held to.
//! Files are made in a sandbox standing for `/`, owned by the test's user,
//! as every root-owned read is tested; nothing real is read.

use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use super::*;
use crate::headless::list::HYPRNUX;
use crate::helper::protocol::{Action, PlanPackage};
use crate::helper::root::HelperRoot;
use crate::test_support::Scratch;

// ---------------------------------------------------------------------------
// Fixtures

fn valid() -> Value {
    json!({
        "v": 1,
        "id": "demo",
        "package": "hyprnux-example",
        "unit": "hyprnux-example.service",
        "file": "example/example.json",
        "key": "example.enabled",
        "version": 1
    })
}

fn with(field: &str, value: Value) -> Value {
    let mut entry = valid();
    entry[field] = value;
    entry
}

fn without(field: &str) -> Value {
    let mut entry = valid();
    entry.as_object_mut().unwrap().remove(field);
    entry
}

fn parse(entry: &Value) -> Result<Entry, EntryError> {
    Entry::parse(entry.to_string().as_bytes(), "demo")
}

/// The field a value is refused for, when it is refused as invalid.
fn invalid_field(entry: &Value) -> Option<Field> {
    match parse(entry) {
        Err(EntryError::Invalid { field, .. }) => Some(field),
        _ => None,
    }
}

fn malformed(entry: &Value) -> bool {
    matches!(parse(entry), Err(EntryError::Malformed(_)))
}

fn owner() -> u32 {
    rustix::process::geteuid().as_raw()
}

/// A sandbox standing for `/`, with the entries' folder in it.
struct Sandbox {
    scratch: Scratch,
    root: SystemRoot,
}

impl Sandbox {
    /// The sandbox, with nothing in it yet.
    fn bare() -> Self {
        let scratch = Scratch::new("activation-entries");
        fs::set_permissions(scratch.path(), fs::Permissions::from_mode(0o755)).unwrap();
        let root = SystemRoot::sandbox(scratch.path()).unwrap();
        Self { scratch, root }
    }

    /// The sandbox with the entries' folder made, 0755 at every level.
    fn new() -> Self {
        let sandbox = Self::bare();
        let mut path = sandbox.scratch.path().to_path_buf();
        for part in DIR.trim_start_matches('/').split('/') {
            path.push(part);
            fs::create_dir(&path).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        sandbox
    }

    fn dir(&self) -> PathBuf {
        self.scratch.path().join(DIR.trim_start_matches('/'))
    }

    fn write(&self, name: &str, bytes: &[u8], mode: u32) {
        let path = self.dir().join(name);
        fs::write(&path, bytes).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
    }

    /// A valid entry with the id `id`, in `<id>.json`, 0644.
    fn entry(&self, id: &str) {
        self.write(
            &format!("{id}.json"),
            with("id", json!(id)).to_string().as_bytes(),
            0o644,
        );
    }

    fn chmod(&self, path: &Path, mode: u32) {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    fn open(&self) -> OwnedFd {
        HelperRoot::sandbox_as_user(self.scratch.path())
            .unwrap()
            .open_dir(Path::new(DIR))
            .unwrap()
    }

    fn load(&self) -> Loaded {
        load(&self.open(), owner()).unwrap()
    }

    fn ids(&self) -> Vec<String> {
        read(&self.root)
            .iter()
            .map(|entry| entry.id.as_str().to_string())
            .collect()
    }
}

// ---------------------------------------------------------------------------
// One entry: the format and each field

#[test]
fn a_valid_entry_is_read_field_by_field() {
    let entry = parse(&valid()).unwrap();
    assert_eq!(entry.id.as_str(), "demo");
    assert_eq!(entry.package.as_str(), "hyprnux-example");
    assert_eq!(entry.unit.as_str(), "hyprnux-example.service");
    assert_eq!(entry.file.as_str(), "example/example.json");
    assert_eq!(entry.key.as_str(), "example.enabled");
    assert_eq!(entry.version.get(), 1);
}

#[test]
fn only_format_1_is_read() {
    assert_eq!(parse(&with("v", json!(2))), Err(EntryError::Format(2)));
    assert_eq!(parse(&with("v", json!(0))), Err(EntryError::Format(0)));
    for bad in [json!("1"), json!(1.0), json!(-1), json!(null), json!(true)] {
        assert!(malformed(&with("v", bad.clone())), "{bad}");
    }
    assert!(malformed(&without("v")));
}

#[test]
fn a_field_that_is_missing_or_of_the_wrong_type_is_refused() {
    for field in ["v", "id", "package", "unit", "file", "key", "version"] {
        assert!(malformed(&without(field)), "{field} missing");
        for bad in [json!(null), json!(true), json!([]), json!({})] {
            assert!(malformed(&with(field, bad.clone())), "{field} = {bad}");
        }
    }
    for field in ["id", "package", "unit", "file", "key"] {
        assert!(malformed(&with(field, json!(1))), "{field} = 1");
    }
}

#[test]
fn an_unknown_field_is_refused() {
    let mut entry = valid();
    entry["extra"] = json!("x");
    assert!(malformed(&entry));
    // Even one that looks like a harmless variant of a known name.
    for name in ["Id", "packages", "exec", "command", "args", "enabled"] {
        let mut entry = valid();
        entry[name] = json!("x");
        assert!(malformed(&entry), "{name}");
    }
}

#[test]
fn text_that_is_not_one_json_object_is_refused() {
    let good = valid().to_string();
    let repeated = good.replacen("\"v\":1", "\"v\":1,\"v\":1", 1);
    for (bytes, why) in [
        (Vec::new(), "empty"),
        (b"{}".to_vec(), "an empty object"),
        (b"[]".to_vec(), "an array"),
        (
            br#"[1,"demo","hyprnux-example","hyprnux-example.service","example/example.json","example.enabled",1]"#
                .to_vec(),
            "an array of the seven values, in order",
        ),
        (b"null".to_vec(), "null"),
        (b"\"demo\"".to_vec(), "a string"),
        (vec![0xff, 0xfe, b'{', b'}'], "not UTF-8"),
        (format!("{good} x").into_bytes(), "trailing text"),
        (format!("{good}{good}").into_bytes(), "two objects"),
        (good.replace('}', "").into_bytes(), "cut short"),
        (repeated.into_bytes(), "a repeated field"),
    ] {
        assert!(
            matches!(Entry::parse(&bytes, "demo"), Err(EntryError::Malformed(_))),
            "{why}"
        );
    }
}

#[test]
fn the_id_follows_its_grammar() {
    for bad in [
        "",
        "Demo",
        "1demo",
        "-demo",
        "de_mo",
        "de mo",
        "de.mo",
        "a/b",
        "../x",
        "d\u{e9}mo",
        &"a".repeat(ID_MAX + 1),
    ] {
        let entry = with("id", json!(bad));
        assert_eq!(
            Entry::parse(entry.to_string().as_bytes(), bad).map_err(|why| match why {
                EntryError::Invalid { field, .. } => Some(field),
                _ => None,
            }),
            Err(Some(Field::Id)),
            "{bad:?}"
        );
    }
    for good in ["a", "demo", "demo-1", "a-b-c", "x9", &"a".repeat(ID_MAX)] {
        let entry = with("id", json!(good));
        let parsed = Entry::parse(entry.to_string().as_bytes(), good).unwrap();
        assert_eq!(parsed.id.as_str(), good);
    }
}

#[test]
fn the_id_is_the_name_of_the_file() {
    let bytes = valid().to_string();
    assert_eq!(
        Entry::parse(bytes.as_bytes(), "other"),
        Err(EntryError::IdMismatch)
    );
    assert_eq!(
        Entry::parse(bytes.as_bytes(), "Demo"),
        Err(EntryError::IdMismatch)
    );
    assert_eq!(
        Entry::parse(bytes.as_bytes(), ""),
        Err(EntryError::IdMismatch)
    );
    assert!(Entry::parse(bytes.as_bytes(), "demo").is_ok());
}

#[test]
fn the_package_is_a_package_name() {
    for bad in [
        "",
        " ",
        "a b",
        "a/b",
        "../x",
        "-x",
        ".x",
        ".",
        "a;b",
        "a\nb",
        "caf\u{e9}",
        &"x".repeat(crate::ident::PACKAGE_NAME_MAX + 1),
    ] {
        assert_eq!(
            invalid_field(&with("package", json!(bad))),
            Some(Field::Package),
            "{bad:?}"
        );
    }
    for good in ["hyprnux-example", "g++", "lib32-x", "a"] {
        assert!(parse(&with("package", json!(good))).is_ok(), "{good}");
    }
}

#[test]
fn the_unit_is_a_plain_service_name() {
    for bad in [
        "",
        "demo",
        ".service",
        "demo.timer",
        "demo.service.timer",
        "demo.socket",
        "../x.service",
        "/etc/systemd/user/x.service",
        "a/b.service",
        "x.service/",
        "Demo.service",
        "demo@.service",
        "demo@x.service",
        "-x.service",
        "_x.service",
        ".x.service",
        "x y.service",
        "x\ny.service",
        "d\u{e9}mo.service",
        &format!("{}.service", "a".repeat(UNIT_MAX - ".service".len() + 1)),
    ] {
        assert_eq!(
            invalid_field(&with("unit", json!(bad))),
            Some(Field::Unit),
            "{bad:?}"
        );
    }
    for good in [
        "hyprnux-example.service",
        "a.service",
        "0.service",
        "a.b_c-d.service",
        &format!("{}.service", "a".repeat(UNIT_MAX - ".service".len())),
    ] {
        assert!(parse(&with("unit", json!(good))).is_ok(), "{good}");
    }
}

#[test]
fn the_file_is_a_relative_json_file_with_no_hidden_part() {
    for bad in [
        "",
        ".json",
        "/abs.json",
        "/etc/passwd",
        "../x.json",
        "a/../b.json",
        "./x.json",
        "a/./b.json",
        ".hidden/x.json",
        "a/.x.json",
        "a//b.json",
        "a/b.json/",
        "x.txt",
        "x",
        "x.json.bak",
        "a b.json",
        "~/x.json",
        "a\\b.json",
        "a..b/c.json",
        "d\u{e9}mo.json",
        "a\nb.json",
        "a/a/a/a/a/a/a/a/a.json",
        &format!("{}.json", "a".repeat(PART_MAX - ".json".len() + 1)),
        &format!("{}.json", "a/".repeat(FILE_MAX)),
    ] {
        assert_eq!(
            invalid_field(&with("file", json!(bad))),
            Some(Field::File),
            "{bad:?}"
        );
    }
    for good in [
        "x.json",
        "example/example.json",
        "A-b_c.1/d.json",
        "a/a/a/a/a/a/a/a.json",
        &format!("{}.json", "a".repeat(PART_MAX - ".json".len())),
    ] {
        assert!(parse(&with("file", json!(good))).is_ok(), "{good}");
    }
}

#[test]
fn the_key_is_a_dot_path_of_plain_words() {
    for bad in [
        "",
        ".",
        ".a",
        "a.",
        "a..b",
        "a b",
        "1a",
        "a.1b",
        "_a",
        "-a",
        "a$",
        "a/b",
        "a[0]",
        "d\u{e9}mo",
        "a\nb",
        "a.b.c.d.e.f.g.h.i",
        &"a".repeat(PART_MAX + 1),
    ] {
        assert_eq!(
            invalid_field(&with("key", json!(bad))),
            Some(Field::Key),
            "{bad:?}"
        );
    }
    for good in [
        "enabled",
        "example.enabled",
        "a.b-c_d",
        "a1.B2",
        "a.b.c.d.e.f.g.h",
        &"a".repeat(PART_MAX),
    ] {
        assert!(parse(&with("key", json!(good))).is_ok(), "{good}");
    }
}

#[test]
fn the_version_is_a_positive_integer() {
    for bad in [json!(0), json!(4_294_967_296_u64)] {
        assert_eq!(
            invalid_field(&with("version", bad.clone())),
            Some(Field::Version),
            "{bad}"
        );
    }
    for bad in [json!(-1), json!(1.5), json!(1.0), json!("1"), json!(null)] {
        assert!(malformed(&with("version", bad.clone())), "{bad}");
    }
    assert_eq!(parse(&with("version", json!(7))).unwrap().version.get(), 7);
    assert_eq!(
        parse(&with("version", json!(4_294_967_295_u64)))
            .unwrap()
            .version
            .get(),
        u32::MAX
    );
}

// ---------------------------------------------------------------------------
// The folder

#[test]
fn a_valid_entry_file_is_read() {
    let sandbox = Sandbox::new();
    sandbox.write("demo.json", valid().to_string().as_bytes(), 0o644);
    let entries = read(&sandbox.root);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0], parse(&valid()).unwrap());
}

#[test]
fn the_entries_come_sorted_by_id() {
    let sandbox = Sandbox::new();
    for id in ["zeta", "alpha", "demo", "beta-2", "beta"] {
        sandbox.entry(id);
    }
    assert_eq!(sandbox.ids(), ["alpha", "beta", "beta-2", "demo", "zeta"]);
}

#[test]
fn a_missing_folder_is_an_empty_list() {
    // Nothing at all under the base.
    let sandbox = Sandbox::bare();
    assert!(read(&sandbox.root).is_empty());
    // A part of the way there.
    fs::create_dir_all(sandbox.scratch.path().join("usr/share")).unwrap();
    assert!(read(&sandbox.root).is_empty());
    // The folder, with nothing in it.
    let sandbox = Sandbox::new();
    assert!(read(&sandbox.root).is_empty());
    assert_eq!(sandbox.load(), Loaded::default());
}

#[test]
fn the_folder_must_not_be_a_link_or_a_file() {
    let sandbox = Sandbox::new();
    sandbox.entry("demo");
    let dir = sandbox.dir();
    let moved = dir.with_file_name("moved.d");
    fs::rename(&dir, &moved).unwrap();
    symlink(&moved, &dir).unwrap();
    assert!(read(&sandbox.root).is_empty());
    fs::remove_file(&dir).unwrap();
    fs::write(&dir, b"{}").unwrap();
    assert!(read(&sandbox.root).is_empty());
    fs::remove_file(&dir).unwrap();
    fs::rename(&moved, &dir).unwrap();
    assert_eq!(sandbox.ids(), ["demo"]);
}

#[test]
fn a_folder_the_group_or_others_can_write_is_not_read() {
    for mode in [0o775, 0o757, 0o777] {
        let sandbox = Sandbox::new();
        sandbox.entry("demo");
        assert_eq!(sandbox.ids(), ["demo"], "control");
        sandbox.chmod(&sandbox.dir(), mode);
        assert!(read(&sandbox.root).is_empty(), "folder {mode:o}");
    }
    // A level above it counts too.
    let sandbox = Sandbox::new();
    sandbox.entry("demo");
    sandbox.chmod(&sandbox.scratch.path().join("usr/share"), 0o775);
    assert!(read(&sandbox.root).is_empty());
}

#[test]
fn a_file_the_group_or_others_can_write_is_left_out() {
    for mode in [0o664, 0o646, 0o666, 0o620, 0o602] {
        let sandbox = Sandbox::new();
        sandbox.write("demo.json", valid().to_string().as_bytes(), mode);
        sandbox.entry("other");
        let loaded = sandbox.load();
        assert_eq!(loaded.entries.len(), 1, "{mode:o}");
        assert_eq!(loaded.entries[0].id.as_str(), "other");
        assert_eq!(loaded.skipped.len(), 1, "{mode:o}");
        assert_eq!(loaded.skipped[0].0, "demo.json");
        assert!(
            matches!(loaded.skipped[0].1, Skip::Untrusted(_)),
            "{mode:o}: {:?}",
            loaded.skipped[0].1
        );
    }
    for mode in [0o644, 0o600, 0o444, 0o755] {
        let sandbox = Sandbox::new();
        sandbox.write("demo.json", valid().to_string().as_bytes(), mode);
        assert_eq!(sandbox.ids(), ["demo"], "{mode:o}");
    }
}

#[test]
fn a_file_or_folder_of_another_owner_is_left_out() {
    let sandbox = Sandbox::new();
    sandbox.entry("demo");
    let dir = sandbox.open();
    // The files are the test user's: read as another owner's they are not
    // trusted.
    let loaded = load(&dir, owner() + 1).unwrap();
    assert!(loaded.entries.is_empty());
    assert!(matches!(loaded.skipped[0].1, Skip::Untrusted(_)));
    assert_eq!(loaded.skipped.len(), 1);
    assert!(read_dir(&dir, owner() + 1).is_empty());
    assert_eq!(read_dir(&dir, owner()).len(), 1);
}

#[test]
fn a_link_is_never_followed() {
    let sandbox = Sandbox::new();
    let dir = sandbox.dir();
    // Out of the folder, and in it.
    let outside = sandbox.scratch.path().join("outside.json");
    fs::write(&outside, valid().to_string()).unwrap();
    sandbox.chmod(&outside, 0o644);
    symlink(&outside, dir.join("demo.json")).unwrap();
    sandbox.write("target.txt", valid().to_string().as_bytes(), 0o644);
    symlink("target.txt", dir.join("inside.json")).unwrap();
    symlink("missing.txt", dir.join("dangling.json")).unwrap();
    symlink(&dir, dir.join("loop.json")).unwrap();
    let loaded = sandbox.load();
    assert!(loaded.entries.is_empty());
    assert_eq!(
        loaded.skipped,
        [
            ("dangling.json".to_string(), Skip::Link),
            ("demo.json".to_string(), Skip::Link),
            ("inside.json".to_string(), Skip::Link),
            ("loop.json".to_string(), Skip::Link),
            ("target.txt".to_string(), Skip::Name),
        ]
    );
}

#[test]
fn a_folder_or_a_pipe_is_not_an_entry() {
    let sandbox = Sandbox::new();
    let folder = sandbox.dir().join("demo.json");
    fs::create_dir(&folder).unwrap();
    sandbox.chmod(&folder, 0o755);
    let pipe = sandbox.dir().join("other.json");
    rustix::fs::mknodat(
        rustix::fs::CWD,
        pipe.as_path(),
        rustix::fs::FileType::Fifo,
        rustix::fs::Mode::from_raw_mode(0o644),
        0,
    )
    .unwrap();
    let loaded = sandbox.load();
    assert!(loaded.entries.is_empty());
    assert_eq!(
        loaded.skipped,
        [
            ("demo.json".to_string(), Skip::NotRegular),
            ("other.json".to_string(), Skip::NotRegular),
        ]
    );
}

#[test]
fn a_file_over_the_size_cap_is_left_out() {
    let padded = |len: usize| {
        let mut text = valid().to_string();
        assert!(text.len() <= len);
        text.extend(std::iter::repeat_n(' ', len - text.len()));
        text
    };
    let cap = ENTRY_BYTES_MAX as usize;
    let sandbox = Sandbox::new();
    sandbox.write("demo.json", padded(cap).as_bytes(), 0o644);
    assert_eq!(sandbox.ids(), ["demo"], "at the cap");
    sandbox.write("demo.json", padded(cap + 1).as_bytes(), 0o644);
    let loaded = sandbox.load();
    assert!(loaded.entries.is_empty());
    assert_eq!(loaded.skipped, [("demo.json".to_string(), Skip::TooLarge)]);
    // Far past it: never read whole.
    sandbox.write("demo.json", &vec![b' '; 1 << 20], 0o644);
    assert_eq!(
        sandbox.load().skipped,
        [("demo.json".to_string(), Skip::TooLarge)]
    );
}

#[test]
fn an_id_that_is_not_the_file_name_is_left_out() {
    let sandbox = Sandbox::new();
    sandbox.write(
        "demo.json",
        with("id", json!("other")).to_string().as_bytes(),
        0o644,
    );
    let loaded = sandbox.load();
    assert!(loaded.entries.is_empty());
    assert_eq!(
        loaded.skipped,
        [("demo.json".to_string(), Skip::Entry(EntryError::IdMismatch))]
    );
    // The one it names is not made by it.
    sandbox.entry("other");
    assert_eq!(sandbox.ids(), ["other"]);
}

#[test]
fn a_file_that_is_not_named_id_json_is_left_out() {
    let sandbox = Sandbox::new();
    let good = valid().to_string();
    for name in [
        "demo",
        "demo.txt",
        "demo.json.bak",
        "demo.JSON",
        "README",
        "demo.json~",
    ] {
        sandbox.write(name, good.as_bytes(), 0o644);
    }
    // A hidden name, an upper-case one and an empty stem.
    for name in [".demo.json", "Demo.json", ".json"] {
        sandbox.write(name, good.as_bytes(), 0o644);
    }
    // Not UTF-8.
    fs::write(sandbox.dir().join(OsStr::from_bytes(b"\xff.json")), &good).unwrap();
    let loaded = sandbox.load();
    assert!(loaded.entries.is_empty());
    assert_eq!(loaded.skipped.len(), 10);
    // Six names that are not `<something>.json`, and the one that is not
    // UTF-8.
    let by_name = |why: &Skip| loaded.skipped.iter().filter(|(_, got)| got == why).count();
    assert_eq!(by_name(&Skip::Name), 7);
    // The three `.json` names whose stem is not the id inside.
    assert_eq!(by_name(&Skip::Entry(EntryError::IdMismatch)), 3);
    assert!(read(&sandbox.root).is_empty());
}

#[test]
fn a_bad_entry_does_not_take_the_good_ones_down() {
    let sandbox = Sandbox::new();
    sandbox.entry("alpha");
    sandbox.write("broken.json", b"{", 0o644);
    let mut evil = with("unit", json!("../../x.service"));
    evil["id"] = json!("evil");
    sandbox.write("evil.json", evil.to_string().as_bytes(), 0o644);
    sandbox.entry("omega");
    assert_eq!(sandbox.ids(), ["alpha", "omega"]);
    let loaded = sandbox.load();
    assert_eq!(loaded.skipped.len(), 2);
    assert!(matches!(
        loaded.skipped[0].1,
        Skip::Entry(EntryError::Malformed(_))
    ));
    assert!(matches!(
        loaded.skipped[1].1,
        Skip::Entry(EntryError::Invalid {
            field: Field::Unit,
            ..
        })
    ));
}

#[test]
fn a_folder_with_too_many_names_is_left_out_whole() {
    let sandbox = Sandbox::new();
    for index in 0..ENTRIES_MAX {
        sandbox.entry(&format!("e{index:02}"));
    }
    assert_eq!(sandbox.load().entries.len(), ENTRIES_MAX, "at the cap");
    sandbox.entry("one-more");
    assert_eq!(load(&sandbox.open(), owner()), Err(Skip::TooMany));
    assert!(read(&sandbox.root).is_empty());
}

// ---------------------------------------------------------------------------
// Two entries with one id

#[test]
fn two_entries_with_the_same_id_are_both_left_out() {
    let mut other = parse(&valid()).unwrap();
    other.package = "hyprnux-other".parse().unwrap();
    let mut third = parse(&valid()).unwrap();
    third.id = "zeta".parse().unwrap();
    let mut first = parse(&valid()).unwrap();
    first.id = "alpha".parse().unwrap();
    let demo = parse(&valid()).unwrap();

    let (kept, duplicated) = select(vec![third.clone(), demo.clone(), other, first.clone()]);
    assert_eq!(kept, [first, third]);
    assert_eq!(duplicated, ["demo".parse::<EntryId>().unwrap()]);

    // Three of one id, and a second id twice.
    let (kept, duplicated) = select(vec![demo.clone(), demo.clone(), demo.clone()]);
    assert!(kept.is_empty());
    assert_eq!(duplicated.len(), 1);

    // Nothing doubled: sorted, none dropped.
    let (kept, duplicated) = select(vec![demo.clone()]);
    assert_eq!(kept, [demo]);
    assert!(duplicated.is_empty());
    assert_eq!(select(Vec::new()), (Vec::new(), Vec::new()));
}

// ---------------------------------------------------------------------------
// The rule: Hyprnux repositories only

fn plan_line(repo: &str, name: &str, action: Action, third: bool) -> PlanPackage {
    PlanPackage {
        repo: repo.parse().unwrap(),
        name: name.parse().unwrap(),
        version: "1.0-1".into(),
        action,
        third_party: third.then(|| repo.parse().unwrap()),
    }
}

fn install_facts<'a>(targets: &'a [String], plan: &'a [PlanPackage]) -> Facts<'a> {
    Facts {
        install: true,
        targets,
        plan,
        replacements: false,
        removals: false,
    }
}

#[test]
fn the_entry_s_package_is_held_to_the_hyprnux_repositories() {
    let entry = parse(&valid()).unwrap();
    let allowed = entry.allowed();
    assert_eq!(allowed.name, "hyprnux-example");
    assert_eq!(allowed.repos, HYPRNUX);

    let targets = ["hyprnux-example".to_string()];
    for repo in HYPRNUX {
        let plan = [plan_line(repo, "hyprnux-example", Action::Install, false)];
        assert_eq!(
            entry.passes_rule(&install_facts(&targets, &plan)),
            Ok(()),
            "{repo}"
        );
    }
    for repo in [
        "extra",
        "core",
        "multilib",
        "aur",
        "hyprnux-other",
        "hyprnux",
    ] {
        let plan = [plan_line(repo, "hyprnux-example", Action::Install, false)];
        assert_eq!(
            entry.passes_rule(&install_facts(&targets, &plan)),
            Err(Reason::Target),
            "{repo}"
        );
    }
    // A target pinned to a repository, on and off the list.
    let pinned = ["hyprnux-core/hyprnux-example".to_string()];
    let plan = [plan_line(
        "hyprnux-core",
        "hyprnux-example",
        Action::Install,
        false,
    )];
    assert_eq!(entry.passes_rule(&install_facts(&pinned, &plan)), Ok(()));
    let pinned = ["extra/hyprnux-example".to_string()];
    assert_eq!(
        entry.passes_rule(&install_facts(&pinned, &plan)),
        Err(Reason::Target)
    );
}

#[test]
fn the_rule_still_refuses_what_the_list_s_rule_refuses() {
    let entry = parse(&valid()).unwrap();
    let targets = ["hyprnux-example".to_string()];
    let line = plan_line("hyprnux-core", "hyprnux-example", Action::Install, false);

    // Not the package the entry names.
    let elsewhere = [plan_line(
        "hyprnux-core",
        "hyprnux-other",
        Action::Install,
        false,
    )];
    assert_eq!(
        entry.passes_rule(&install_facts(&targets, &elsewhere)),
        Err(Reason::Target)
    );
    let other_targets = ["hyprnux-other".to_string()];
    assert_eq!(
        entry.passes_rule(&install_facts(&other_targets, std::slice::from_ref(&line))),
        Err(Reason::Target)
    );

    // A third-party line, a pending upgrade, an extra target.
    let third = [plan_line(
        "hyprnux-core",
        "hyprnux-example",
        Action::Install,
        true,
    )];
    assert_eq!(
        entry.passes_rule(&install_facts(&targets, &third)),
        Err(Reason::ThirdParty)
    );
    let upgrade = [
        line.clone(),
        plan_line("extra", "glibc", Action::Upgrade, false),
    ];
    assert_eq!(
        entry.passes_rule(&install_facts(&targets, &upgrade)),
        Err(Reason::UpdatesPending)
    );
    let two = ["hyprnux-example".to_string(), "glibc".to_string()];
    assert_eq!(
        entry.passes_rule(&install_facts(&two, std::slice::from_ref(&line))),
        Err(Reason::Target)
    );
    let mut not_install = install_facts(&targets, std::slice::from_ref(&line));
    not_install.install = false;
    assert_eq!(entry.passes_rule(&not_install), Err(Reason::Target));
}

#[test]
fn an_entry_holds_the_name_it_has_not_another() {
    let mut other = parse(&valid()).unwrap();
    other.package = "hyprnux-other".parse().unwrap();
    let first = parse(&valid()).unwrap().allowed();
    let second = other.allowed();
    assert_eq!(first.name, "hyprnux-example");
    assert_eq!(second.name, "hyprnux-other");
    // The same name again is the same string, not a second leak.
    assert!(std::ptr::eq(
        first.name,
        parse(&valid()).unwrap().allowed().name
    ));
}
