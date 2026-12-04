use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use super::*;
use crate::backend::pacman::index::{OfferedRow, PackageRow};
use crate::backend::pacman::questions::ShownText;
use crate::catalog::appstream::{self, Origin};
use crate::catalog::search::{Disclosure, DocId};
use crate::catalog::snapshot::{Endorsement, Snapshot};
use crate::catalog::swcatalog::{self, CollectionName, SwCatalog};
use crate::catalog::{Lang, PackageKey};
use crate::helper::root::HelperRoot;
use crate::i18n::language::Scope;
use crate::test_support::{editorial_in_root, editorial_qa_dir, write_editorial, Scratch};

/// GIMP picked, Firefox a starter with a tagline, an app new on a day; each
/// on its `extra` package. Nested 6 deep, the most [`DEPTH_MAX`] allows.
const VALID: &str = concat!(
    r#"{"version":1,"entries":["#,
    r#"{"id":"org.gimp.GIMP","kind":"pick","sources":[{"pacman":{"repo":"extra","package":"gimp"}}]},"#,
    r#"{"id":"org.mozilla.firefox","kind":"starter","sources":[{"pacman":{"repo":"extra","package":"firefox"}},"#,
    r#"{"pacman":{"repo":"hyprnux-pro","package":"firefox"}}],"tagline":{"en":"Browse freely","fr":"Naviguez librement"}},"#,
    r#"{"id":"org.example.New","kind":"new","added":"2026-10-01","sources":[{"pacman":{"repo":"extra","package":"example"}}]}"#,
    r#"]}"#
);

fn lang(tag: &str) -> Lang {
    tag.parse().unwrap()
}

fn app(id: &str) -> DocId {
    DocId::App(id.parse().unwrap())
}

/// `name` offered by `repo`, which the index pinned as the first one
/// (`pinned`) or not.
fn row(name: &str, repo: &str, pinned: bool) -> PackageRow {
    PackageRow {
        name: name.parse().unwrap(),
        offered: Some(OfferedRow {
            repo: repo.parse().unwrap(),
            version: Some(ShownText::new("1-1")),
            summary: Some(ShownText::new("A public test package")),
            download_bytes: None,
            installed_bytes: None,
            licenses: Vec::new(),
            build_date: None,
            pinned,
            url: None,
        }),
        installed: None,
    }
}

/// A desktop application `id` named `name`, of the package `package`.
fn component(id: &str, name: &str, package: &str) -> String {
    format!(
        "<component type=\"desktop-application\"><id>{id}</id><name>{name}</name>\
         <summary>A test app</summary><pkgname>{package}</pkgname>\
         <categories><category>Graphics</category></categories></component>"
    )
}

fn catalog(components: &[String]) -> SwCatalog {
    let xml = format!(
        "<components version=\"1.0\">{}</components>",
        components.concat()
    );
    SwCatalog {
        state: swcatalog::State::Present,
        collections: vec![(
            CollectionName::parse("extra.xml").unwrap(),
            appstream::parse(xml.as_bytes(), &Origin::default()).unwrap(),
        )],
        unread: Vec::new(),
    }
}

/// GIMP, Firefox and the new app, each on its own `extra` package.
fn three_apps() -> SwCatalog {
    catalog(&[
        component("org.gimp.GIMP", "GIMP", "gimp"),
        component("org.mozilla.firefox", "Firefox", "firefox"),
        component("org.example.New", "New app", "example"),
    ])
}

fn three_rows() -> Vec<PackageRow> {
    ["gimp", "firefox", "example"]
        .into_iter()
        .map(|name| row(name, "extra", true))
        .collect()
}

fn build(rows: &[PackageRow], catalog: &SwCatalog, editorial: &Editorial) -> Snapshot {
    Snapshot::build_with(rows, catalog, editorial, &lang("en"), 1, None, None)
}

fn parsed(text: &str) -> Editorial {
    read::parse(text.as_bytes()).unwrap()
}

fn picks(snapshot: &Snapshot) -> Vec<&str> {
    snapshot
        .items
        .iter()
        .filter(|item| item.endorsement == Some(Endorsement::Pick))
        .map(|item| item.name.as_str())
        .collect()
}

/// One pick of `id` on `sources` (`repo/package`, …).
fn pick(id: &str, sources: &[&str]) -> Editorial {
    let sources: Vec<String> = sources
        .iter()
        .map(|source| {
            let (repo, package) = source.split_once('/').unwrap();
            format!(r#"{{"pacman":{{"repo":"{repo}","package":"{package}"}}}}"#)
        })
        .collect();
    parsed(&format!(
        r#"{{"version":1,"entries":[{{"id":"{id}","kind":"pick","sources":[{}]}}]}}"#,
        sources.join(",")
    ))
}

#[test]
fn a_valid_file_marks_the_pick_and_fills_the_shelves() {
    let editorial = parsed(VALID);
    let firefox = &editorial.entries()[1];
    assert_eq!(firefox.sources.len(), 2);
    let tagline = firefox.tagline.as_ref().unwrap();
    assert_eq!(tagline.get(&lang("fr-CA")).unwrap(), "Naviguez librement");
    assert_eq!(tagline.get(&lang("de")).unwrap(), "Browse freely");
    let added = editorial.entries()[2].added.unwrap();
    assert_eq!(crate::calendar::civil_from_days(added), (2026, 10, 1));

    let snapshot = build(&three_rows(), &three_apps(), &editorial);
    assert_eq!(picks(&snapshot), ["GIMP"]);
    let at = |id: &str| snapshot.by_id[&app(id)];
    let marks = &snapshot.editorial;
    assert_eq!(marks.starters, [at("org.mozilla.firefox")]);
    assert_eq!(marks.new, [(at("org.example.New"), added)]);
    assert_eq!(
        marks.matched,
        Matched {
            pick: 1,
            starter: 1,
            new: 1,
            ..Matched::default()
        }
    );
    assert_eq!(marks.picks, [at("org.gimp.GIMP")]);
    assert!(marks.featured.is_empty() && marks.popular.is_empty());
    assert!(marks.collections.is_empty());
    assert!(marks.unmatched.is_empty());
    // The tagline is held, never indexed: a search for it finds nothing.
    let results = snapshot.search.search("Naviguez", Disclosure::Basic, 10);
    assert!(results.main.is_empty() && results.more.is_empty());
}

/// Test 1: a repository listed before `extra` ships `gimp`, so the index's
/// row (and the app's Offering) is that repository's: Arch's pick does not
/// match, nor does a pick of the third party's against an `extra` row.
#[test]
fn a_third_party_package_of_the_same_name_is_never_marked() {
    let gimp = catalog(&[component("org.gimp.GIMP", "GIMP", "gimp")]);
    let third = [row("gimp", "thirdparty", true)];
    let extra = [row("gimp", "extra", true)];
    let snapshot = build(&third, &gimp, &pick("org.gimp.GIMP", &["extra/gimp"]));
    assert!(picks(&snapshot).is_empty());
    assert_eq!(snapshot.editorial.unmatched[0].why, Miss::NoSource);
    let snapshot = build(&extra, &gimp, &pick("org.gimp.GIMP", &["thirdparty/gimp"]));
    assert!(picks(&snapshot).is_empty());
    // The same name in another package is no match either.
    let snapshot = build(&extra, &gimp, &pick("org.gimp.GIMP", &["extra/gimp-git"]));
    assert!(picks(&snapshot).is_empty());
    // The pair itself matches.
    let snapshot = build(&extra, &gimp, &pick("org.gimp.GIMP", &["extra/gimp"]));
    assert_eq!(picks(&snapshot), ["GIMP"]);
}

/// Test 2: a repository the index could not prove first (an unread or
/// partial one before it, or no known order) marks nothing.
#[test]
fn a_repository_not_pinned_as_first_marks_nothing() {
    let gimp = catalog(&[component("org.gimp.GIMP", "GIMP", "gimp")]);
    let snapshot = build(
        &[row("gimp", "extra", false)],
        &gimp,
        &pick("org.gimp.GIMP", &["extra/gimp"]),
    );
    assert!(picks(&snapshot).is_empty());
    assert_eq!(snapshot.editorial.unmatched[0].why, Miss::DoubtfulRepo);
    assert_eq!(snapshot.editorial.matched, Matched::default());
}

/// Test 3: an id that is an alias resolves to the card it was folded into,
/// and the sources are still checked on that card.
#[test]
fn an_alias_resolves_then_the_sources_are_checked_on_its_card() {
    let birdfont_xml = "<component type=\"desktop-application\"><id>birdfont.desktop</id>\
         <name>Birdfont</name><summary>Edit fonts</summary><pkgname>birdfont</pkgname>\
         <launchable type=\"desktop-id\">birdfont.desktop</launchable></component>\
         <component><id>org.birdfont.birdfont</id><name>birdfont</name>\
         <pkgname>birdfont</pkgname>\
         <launchable type=\"desktop-id\">birdfont.desktop</launchable></component>";
    let birdfont = SwCatalog {
        state: swcatalog::State::Present,
        collections: vec![(
            CollectionName::parse("extra.xml").unwrap(),
            appstream::parse(
                format!("<components version=\"1.0\">{birdfont_xml}</components>").as_bytes(),
                &Origin::default(),
            )
            .unwrap(),
        )],
        unread: Vec::new(),
    };
    let rows = [row("birdfont", "extra", true), row("other", "extra", true)];
    let alias = "org.birdfont.birdfont";
    let snapshot = build(&rows, &birdfont, &pick(alias, &["extra/birdfont"]));
    assert_eq!(snapshot.items[snapshot.by_id[&app(alias)]].name, "Birdfont");
    assert_eq!(picks(&snapshot), ["Birdfont"]);
    // The alias with a package the card does not have marks nothing, and
    // no other item (`other` is an item of its own).
    let snapshot = build(&rows, &birdfont, &pick(alias, &["extra/other"]));
    assert!(picks(&snapshot).is_empty());
    assert_eq!(snapshot.editorial.unmatched[0].why, Miss::NoSource);
}

/// Test 3, an alias two apps claim: only the item `by_id` holds it for is
/// tried, and only its own sources match. An id held by a package with no
/// component is not an app.
#[test]
fn a_shared_alias_marks_only_its_holder_and_only_on_its_sources() {
    let rows = [
        row("first", "extra", true),
        row("second", "extra", true),
        row("lone", "extra", true),
    ];
    let snapshot = build(
        &rows,
        &catalog(&[
            component("org.example.First", "First", "first"),
            component("org.example.Second", "Second", "second"),
        ]),
        &Editorial::empty(),
    );
    let mut items = snapshot.items.clone();
    let mut by_id = snapshot.by_id.clone();
    let first = by_id[&app("org.example.First")];
    let lone = items
        .iter()
        .position(|item| item.name == "lone")
        .expect("the package with no component");
    // As `index_ids` leaves it: the first item by id keeps the alias.
    by_id.insert(app("org.example.Shared"), first);
    by_id.insert(app("org.example.Lone"), lone);
    let mut mark = |editorial: &Editorial| {
        for item in items.iter_mut() {
            item.endorsement = None;
        }
        let marks = apply(editorial, &mut items, &by_id, &rows);
        let marked: Vec<String> = items
            .iter()
            .filter(|item| item.endorsement.is_some())
            .map(|item| item.name.clone())
            .collect();
        (marked, marks)
    };
    let (marked, marks) = mark(&pick("org.example.Shared", &["extra/second"]));
    assert!(marked.is_empty());
    assert_eq!(marks.unmatched[0].why, Miss::NoSource);
    let (marked, _) = mark(&pick("org.example.Shared", &["extra/first"]));
    assert_eq!(marked, ["First"]);
    let (marked, marks) = mark(&pick("org.example.Lone", &["extra/lone"]));
    assert!(marked.is_empty());
    assert_eq!(marks.unmatched[0].why, Miss::NotAnApp);
    let (_, marks) = mark(&pick("org.example.Nowhere", &["extra/first"]));
    assert_eq!(marks.unmatched[0].why, Miss::NoApp);
}

/// An app with two pacman Offerings, both pinned: the mark records the one
/// whose `(repo, package)` the entry names, not the first Offering (the
/// install action will target it).
#[test]
fn the_mark_records_the_offering_that_matched() {
    let foo = catalog(&[
        "<component type=\"desktop-application\"><id>org.example.Foo</id><name>Foo</name>\
         <summary>A test app</summary><pkgname>foo</pkgname><pkgname>foo-bin</pkgname>\
         </component>"
            .to_owned(),
    ]);
    let rows = [
        row("foo", "hyprnux-pro", true),
        row("foo-bin", "extra", true),
    ];
    let key = |repo: &str, name: &str| PackageKey::Pacman {
        repo: Some(repo.parse().unwrap()),
        name: name.parse().unwrap(),
    };
    let id = app("org.example.Foo");
    for (named, matched) in [
        ("extra/foo-bin", key("extra", "foo-bin")),
        ("hyprnux-pro/foo", key("hyprnux-pro", "foo")),
    ] {
        let snapshot = build(&rows, &foo, &pick("org.example.Foo", &[named]));
        let at = snapshot.by_id[&id];
        let offered: Vec<_> = snapshot.items[at]
            .entry
            .offerings()
            .iter()
            .map(|offering| &offering.key)
            .collect();
        assert_eq!(offered.len(), 2, "{named}");
        let marks = &snapshot.editorial;
        assert_eq!(picks(&snapshot), ["Foo"], "{named}");
        assert_eq!(
            marks.matched_offering(&id, EntryKind::Pick),
            Some(&matched),
            "{named}"
        );
        // No other kind, no other item.
        assert_eq!(marks.matched_offering(&id, EntryKind::Starter), None);
        assert_eq!(
            marks.matched_offering(&app("org.example.Nowhere"), EntryKind::Pick),
            None
        );
    }
    // The Offerings sort by key, so one of the two cases names the second:
    // recording the first Offering would fail it.
}

/// The file as `--qa-editorial-dir` reads it.
fn read_qa(label: &str, bytes: &[u8]) -> Read {
    let dir = editorial_qa_dir(label, bytes);
    EditorialSource::qa(dir.path().to_path_buf()).read()
}

fn entries_json(count: usize, kind: &str) -> String {
    let entries: Vec<String> = (0..count)
        .map(|n| {
            let added = if kind == "new" {
                r#","added":"2026-10-01""#
            } else {
                ""
            };
            format!(
                r#"{{"id":"org.example.app{n}","kind":"{kind}"{added},"sources":[{{"pacman":{{"repo":"extra","package":"app{n}"}}}}]}}"#
            )
        })
        .collect();
    format!(r#"{{"version":1,"entries":[{}]}}"#, entries.join(","))
}

/// Test 4: each case is the valid file with one fault. The whole file is
/// refused, and its valid entries mark nothing.
#[test]
fn any_fault_refuses_the_whole_file() {
    let swap = |from: &str, to: &str| {
        assert!(VALID.contains(from), "{from}");
        VALID.replacen(from, to, 1).into_bytes()
    };
    let gimp_source = r#"{"pacman":{"repo":"extra","package":"gimp"}}"#;
    let mut padded = VALID.as_bytes().to_vec();
    padded.resize(FILE_MAX as usize + 1, b' ');
    let deep = format!(
        r#"{{"version":1,"entries":[],"x":{}{}}}"#,
        "[".repeat(10_000),
        "]".repeat(10_000)
    );
    let mut not_utf8 = VALID.as_bytes().to_vec();
    not_utf8.insert(VALID.find("GIMP").unwrap(), 0xff);
    let mut bom = b"\xEF\xBB\xBF".to_vec();
    bom.extend_from_slice(VALID.as_bytes());
    let fr = r#""fr":"Naviguez librement""#;
    let cases: Vec<(&str, Vec<u8>, Refused)> = vec![
        ("too large", padded, Refused::Fault("too-large")),
        (
            "depth 7",
            swap(r#""package":"gimp"}"#, r#""package":"gimp","x":[1]}"#),
            Refused::Fault("too-deep"),
        ),
        ("10 000 deep", deep.into_bytes(), Refused::Fault("too-deep")),
        ("bom", bom, Refused::Fault("bom")),
        ("not utf-8", not_utf8, Refused::Fault("not-utf8")),
        (
            "syntax",
            swap(r#""version":1,"#, r#""version":1,,"#),
            Refused::Fault("syntax"),
        ),
        (
            "unknown field",
            swap(r#""kind":"pick","#, r#""kind":"pick","banner":"b.png","#),
            Refused::Fault("schema"),
        ),
        (
            "unknown top-level field",
            swap(r#""version":1,"#, r#""version":1,"aliases":{},"#),
            Refused::Fault("schema"),
        ),
        (
            "unknown source field",
            swap(r#""package":"gimp"}"#, r#""package":"gimp","x":1}"#),
            Refused::Fault("schema"),
        ),
        (
            "version 2",
            swap(r#""version":1"#, r#""version":2"#),
            Refused::Version(2),
        ),
        (
            "a key twice",
            swap(r#""kind":"pick","#, r#""kind":"pick","kind":"pick","#),
            Refused::Fault("schema"),
        ),
        (
            "a tagline key twice",
            swap(fr, &format!(r#"{fr},"fr":"Autre""#)),
            Refused::Fault("schema"),
        ),
        (
            "61 chars",
            swap("Browse freely", &"é".repeat(61)),
            Refused::Fault("tagline"),
        ),
        (
            "U+202E",
            swap("Browse freely", "Browse \u{202E}freely"),
            Refused::Fault("tagline"),
        ),
        (
            "U+202E escaped",
            swap("Browse freely", r"Browse \u202efreely"),
            Refused::Fault("tagline"),
        ),
        (
            "a newline",
            swap("Browse freely", r"Browse\nfreely"),
            Refused::Fault("tagline"),
        ),
        (
            "no en",
            swap(r#""en":"Browse freely","#, ""),
            Refused::Fault("tagline"),
        ),
        (
            "a spelling not canonical",
            swap(r#""fr":"#, r#""fr_fr":"#),
            Refused::Fault("tagline"),
        ),
        (
            "a space at an end",
            swap("Browse freely", "Browse freely "),
            Refused::Fault("tagline"),
        ),
        (
            "added on a pick",
            swap(
                r#""kind":"pick","#,
                r#""kind":"pick","added":"2026-10-01","#,
            ),
            Refused::Fault("added"),
        ),
        (
            "new without added",
            swap(r#""added":"2026-10-01","#, ""),
            Refused::Fault("added"),
        ),
        (
            "no such day",
            swap("2026-10-01", "2026-02-30"),
            Refused::Fault("added"),
        ),
        (
            "a year out of range",
            swap("2026-10-01", "2019-10-01"),
            Refused::Fault("added"),
        ),
        (
            "a flatpak source",
            swap(
                gimp_source,
                r#"{"flatpak":{"remote":"flathub","ref":"app/org.gimp.GIMP/x86_64/stable"}}"#,
            ),
            Refused::Fault("schema"),
        ),
        (
            "no source",
            swap(gimp_source, ""),
            Refused::Fault("sources"),
        ),
        (
            "nine sources",
            swap(gimp_source, &[gimp_source; 9].join(",")),
            Refused::Fault("sources"),
        ),
        (
            "a bad repository name",
            swap(
                r#""repo":"extra","package":"gimp""#,
                r#""repo":"ex tra","package":"gimp""#,
            ),
            Refused::Fault("schema"),
        ),
        (
            "an (id, kind) twice",
            format!(
                r#"{},{{"id":"org.gimp.GIMP","kind":"pick","sources":[{gimp_source}]}}]}}"#,
                &VALID[..VALID.len() - 2]
            )
            .into_bytes(),
            Refused::Fault("duplicate-entry"),
        ),
        (
            "1025 entries",
            entries_json(ENTRIES_MAX + 1, "pick").into_bytes(),
            Refused::Fault("too-many-entries"),
        ),
        (
            "49 starters",
            entries_json(SHELF_MAX + 1, "starter").into_bytes(),
            Refused::Fault("too-many-starters"),
        ),
        (
            "49 new",
            entries_json(SHELF_MAX + 1, "new").into_bytes(),
            Refused::Fault("too-many-new"),
        ),
    ];
    let snapshot_of = |read: &Read| build(&three_rows(), &three_apps(), &read.editorial);
    for (case, bytes, refused) in cases {
        let read = read_qa("editorial-fault", &bytes);
        assert_eq!(read.state, State::Refused(refused), "{case}");
        assert!(read.editorial.entries().is_empty(), "{case}");
        let snapshot = snapshot_of(&read);
        assert!(picks(&snapshot).is_empty(), "{case}");
        assert_eq!(snapshot.editorial, Marks::default(), "{case}");
    }
    // The bounds themselves pass: the largest file, 1024 picks, 48 of each
    // shelf, 8 sources, 60 chars.
    let mut largest = VALID.as_bytes().to_vec();
    largest.resize(FILE_MAX as usize, b' ');
    let read = read_qa("editorial-largest", &largest);
    assert_eq!(read.state, State::Present);
    assert_eq!(picks(&snapshot_of(&read)), ["GIMP"]);
    for text in [
        entries_json(ENTRIES_MAX, "pick"),
        entries_json(SHELF_MAX, "starter"),
        entries_json(SHELF_MAX, "new"),
        VALID.replacen(gimp_source, &[gimp_source; 8].join(","), 1),
        VALID.replacen("Browse freely", &"é".repeat(60), 1),
    ] {
        assert!(read::parse(text.as_bytes()).is_ok());
    }
}

/// The security review's list: every format character (Cf) is refused in
/// a tagline but ZWNJ and ZWJ, and every control (Cc) and line or
/// paragraph separator, raw or escaped.
#[test]
fn a_tagline_with_an_invisible_or_control_character_is_refused() {
    let with = |c: char| VALID.replacen("Browse freely", &format!("Browse{c}freely"), 1);
    // As JSON escapes it: a pair of surrogates beyond the BMP.
    let escaped = |c: char| {
        let units: String = c
            .encode_utf16(&mut [0; 2])
            .iter()
            .map(|unit| format!("\\u{unit:04x}"))
            .collect();
        VALID.replacen("Browse freely", &format!("Browse{units}freely"), 1)
    };
    let refused = [
        '\u{200E}',
        '\u{200F}',
        '\u{061C}',
        '\u{FEFF}',
        '\u{200B}',
        '\u{2060}',
        '\u{202A}',
        '\u{202B}',
        '\u{202C}',
        '\u{202D}',
        '\u{202E}',
        '\u{2066}',
        '\u{2067}',
        '\u{2068}',
        '\u{2069}',
        '\u{00AD}',
        '\u{E0041}',
        '\u{0000}',
        '\u{0007}',
        '\n',
        '\t',
        '\r',
        '\u{007F}',
        '\u{0085}',
        '\u{009B}',
        '\u{2028}',
        '\u{2029}',
    ];
    for c in refused {
        // JSON itself refuses a raw C0 control in a string.
        let raw = if c < ' ' { "syntax" } else { "tagline" };
        for (text, word) in [(with(c), raw), (escaped(c), "tagline")] {
            assert_eq!(
                read::parse(text.as_bytes()),
                Err(Refused::Fault(word)),
                "U+{:04X}",
                c as u32
            );
        }
    }
    for c in ['\u{200C}', '\u{200D}'] {
        for text in [with(c), escaped(c)] {
            let editorial = read::parse(text.as_bytes()).expect("ZWNJ and ZWJ stay");
            let tagline = editorial.entries()[1].tagline.as_ref().unwrap();
            assert_eq!(
                tagline.get(&lang("en")).unwrap(),
                &format!("Browse{c}freely")
            );
        }
    }
    // Plain text of any script passes.
    assert!(read::plain_text("Naviguez librement — 自由に"));
}

fn chmod(path: &Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

/// Test 5: what is not root's (here: the developer's) and closed to
/// others, or is reached through a link, or is not a regular file, is
/// refused, never read.
#[test]
fn a_file_or_folder_that_is_not_trusted_is_refused() {
    let valid = VALID.as_bytes();
    let untrusted = State::Refused(Refused::Fault("untrusted"));
    let qa = |dir: &Path| EditorialSource::qa(dir.to_path_buf()).read().state;

    let dir = editorial_qa_dir("editorial-gw-file", valid);
    assert_eq!(qa(dir.path()), State::Present);
    chmod(&dir.path().join(FILE_NAME), 0o664);
    assert_eq!(qa(dir.path()), untrusted);

    let dir = editorial_qa_dir("editorial-gw-folder", valid);
    chmod(dir.path(), 0o775);
    assert_eq!(qa(dir.path()), untrusted);

    let dir = editorial_qa_dir("editorial-link-file", valid);
    let elsewhere = editorial_qa_dir("editorial-link-target", valid);
    fs::remove_file(dir.path().join(FILE_NAME)).unwrap();
    std::os::unix::fs::symlink(elsewhere.path().join(FILE_NAME), dir.path().join(FILE_NAME))
        .unwrap();
    assert_eq!(qa(dir.path()), untrusted);

    let fifo = Scratch::new("editorial-fifo");
    chmod(fifo.path(), 0o755);
    rustix::fs::mknodat(
        rustix::fs::CWD,
        fifo.path().join(FILE_NAME),
        rustix::fs::FileType::Fifo,
        rustix::fs::Mode::from_raw_mode(0o644),
        0,
    )
    .expect("mkfifo");
    // Opened without blocking, though nothing writes to it.
    assert_eq!(qa(fifo.path()), untrusted);

    // Another owner: the trust walk as another uid.
    let dir = editorial_qa_dir("editorial-owner", valid);
    let euid = rustix::process::geteuid().as_raw();
    let other = HelperRoot::sandbox(dir.path(), euid + 1).ok();
    assert_eq!(read::open(other, Path::new("/")).err(), Some("untrusted"));
    // No trust at all (a release build's QA folder).
    assert_eq!(read::open(None, Path::new("/")).err(), Some("untrusted"));

    // A linked folder on the system path, in a sandbox root.
    let sandbox = Scratch::new("editorial-link-folder");
    let base = sandbox.path().join("system");
    let root = SystemRoot::sandbox(base.clone()).unwrap();
    let share = base.join("usr/share/hyprnux-store");
    fs::create_dir_all(&share).unwrap();
    for folder in share
        .ancestors()
        .take_while(|folder| folder.starts_with(&base))
    {
        chmod(folder, 0o755);
    }
    std::os::unix::fs::symlink(elsewhere.path(), share.join("editorial")).unwrap();
    assert_eq!(EditorialSource::system(&root).read().state, untrusted);
    // The same folder, real: read.
    fs::remove_file(share.join("editorial")).unwrap();
    editorial_in_root(&root, valid);
    assert_eq!(EditorialSource::system(&root).read().state, State::Present);
}

/// Only the system path is read: a file in a user's data folder (here, the
/// sandbox's `~/.local/share`) is never looked at, and no other name of the
/// folder is opened.
#[test]
fn only_the_one_system_file_is_read() {
    let sandbox = Scratch::new("editorial-user-folder");
    let base = sandbox.path().join("system");
    fs::create_dir_all(&base).unwrap();
    let root = SystemRoot::sandbox(base.clone()).unwrap();
    write_editorial(
        &base.join("home/someone/.local/share/hyprnux-store/editorial"),
        VALID.as_bytes(),
    );
    let source = EditorialSource::system(&root);
    assert_eq!(
        source.file_path(),
        base.join("usr/share/hyprnux-store/editorial/editorial.json")
    );
    assert_eq!(source.read().state, State::Missing);
    // A temporary name of libalpm's, and any other name, is not the file.
    let dir = base.join("usr/share/hyprnux-store/editorial");
    fs::create_dir_all(&dir).unwrap();
    for folder in dir
        .ancestors()
        .take_while(|folder| folder.starts_with(&base))
    {
        chmod(folder, 0o755);
    }
    fs::write(dir.join("alpmtmp.a1b2c3"), VALID).unwrap();
    fs::write(dir.join("editorial.json.pacnew"), VALID).unwrap();
    assert_eq!(source.read().state, State::Missing);
}

/// A refused re-read leaves no editorial data, never the last good read;
/// the same file is not read again, and its refusal is logged once.
#[test]
fn a_refused_reread_clears_the_data_and_is_logged_once_per_change() {
    let dir = editorial_qa_dir("editorial-reread", VALID.as_bytes());
    let source = EditorialSource::qa(dir.path().to_path_buf());
    let good = source.read();
    assert_eq!(good.state, State::Present);
    assert_eq!(good.log_line(None), None);
    let again = source.read_after(Some(&good));
    assert!(again.same(&good));
    assert!(Arc::ptr_eq(&again.editorial, &good.editorial));

    write_editorial(dir.path(), br#"{"version":1,"entries":[}"#);
    let bad = source.read_after(Some(&good));
    assert_eq!(bad.state, State::Refused(Refused::Fault("syntax")));
    assert!(bad.editorial.entries().is_empty());
    let line = bad.log_line(Some(&good)).unwrap();
    assert_eq!(
        line,
        "hyprnux-store: the editorial file is refused (syntax): no app is marked"
    );
    assert_eq!(source.read_after(Some(&bad)).log_line(Some(&bad)), None);

    write_editorial(dir.path(), br#"{"version":3,"entries":[]}"#);
    let newer = source.read_after(Some(&bad));
    assert_eq!(
        newer.log_line(Some(&bad)).unwrap(),
        "hyprnux-store: the editorial file is version 3, this store reads 1: no app is marked"
    );
    fs::remove_file(dir.path().join(FILE_NAME)).unwrap();
    let gone = source.read_after(Some(&newer));
    assert_eq!(gone.state, State::Missing);
    assert_eq!(gone.log_line(Some(&newer)), None);
}

/// Test 8: with the same tier, a picked app ranks above its unpicked twin.
#[test]
fn a_pick_lifts_its_app_in_search() {
    let twins = catalog(&[
        component("org.example.DrawA", "Draw Alpha", "drawa"),
        component("org.example.DrawB", "Draw Beta", "drawb"),
    ]);
    let rows = [row("drawa", "extra", true), row("drawb", "extra", true)];
    let order = |editorial: &Editorial| -> Vec<DocId> {
        let snapshot = build(&rows, &twins, editorial);
        let results = snapshot.search.search("draw", Disclosure::Basic, 10);
        results.main.iter().map(|hit| hit.id.clone()).collect()
    };
    let (a, b) = (app("org.example.DrawA"), app("org.example.DrawB"));
    assert_eq!(order(&Editorial::empty()), [a.clone(), b.clone()]);
    assert_eq!(order(&pick("org.example.DrawB", &["extra/drawb"])), [b, a]);
}

#[test]
fn the_unmatched_lines_name_the_id_never_a_repository_and_repeat_nothing() {
    let editorial = pick("org.example.Missing", &["zqxrepo/zqxpackage"]);
    let snapshot = build(&three_rows(), &three_apps(), &editorial);
    let lines = unmatched_lines(&[], &snapshot.editorial.unmatched);
    assert_eq!(
        lines,
        ["hyprnux-store: editorial org.example.Missing (pick) marks nothing: no-app"]
    );
    assert!(!lines[0].contains("zqx"));
    // A rebuild with the same misses says nothing again.
    let unmatched = &snapshot.editorial.unmatched;
    assert!(unmatched_lines(unmatched, unmatched).is_empty());
    // Many: 32 lines, then the count.
    let many: Vec<Unmatched> = (0..40)
        .map(|n| Unmatched {
            id: format!("org.example.app{n}").parse().unwrap(),
            kind: EntryKind::Starter,
            why: Miss::NoSource,
        })
        .collect();
    let lines = unmatched_lines(&many[..5], &many);
    assert_eq!(lines.len(), 33);
    assert!(lines[0].contains("org.example.app5 (starter) marks nothing: no-source"));
    assert_eq!(
        lines[32],
        "hyprnux-store: editorial: 3 more entries mark nothing"
    );
}

/// Test 9: a QA folder without the file is refused, whatever the system
/// has; the system's file is never read in its place.
#[test]
fn a_missing_qa_file_is_refused_and_nothing_else_is_read() {
    let empty = Scratch::new("editorial-qa-missing");
    let qa = EditorialSource::qa(empty.path().to_path_buf());
    assert!(qa.is_qa());
    assert_eq!(qa.read().state, State::Missing);
    assert_eq!(qa.qa_refusal(), Some("missing"));
    assert_eq!(qa.file_path(), empty.path().join(FILE_NAME));
    let absent = EditorialSource::qa(empty.path().join("absent"));
    assert_eq!(absent.qa_refusal(), Some("missing"));
    let bad = editorial_qa_dir("editorial-qa-bad", b"{}");
    assert_eq!(
        EditorialSource::qa(bad.path().to_path_buf()).qa_refusal(),
        Some("schema")
    );
    let good = editorial_qa_dir("editorial-qa-good", VALID.as_bytes());
    assert_eq!(
        EditorialSource::qa(good.path().to_path_buf()).qa_refusal(),
        None
    );
    // The system's source never refuses a run.
    let sandbox = Scratch::new("editorial-qa-system");
    let root = SystemRoot::sandbox(sandbox.path().to_path_buf()).unwrap();
    assert_eq!(EditorialSource::system(&root).qa_refusal(), None);
    assert_eq!(
        EditorialSource::real(&root, Some(empty.path().to_path_buf())),
        qa
    );
}

/// A scope that may read dev tiers: a user's own, no config folder.
fn user_scope() -> Scope {
    Scope::test_user()
}

/// A debug build run from the source checkout reads the checkout's
/// `hyprnux-store-editorial` folder, with the QA folder over it and the
/// system's file under it. Root, a release build, no checkout and a folder
/// that is not there read the system's file as before.
#[test]
fn the_dev_checkout_tier_stands_between_the_qa_folder_and_the_system() {
    let sandbox = Scratch::new("editorial-dev-tier");
    let root = SystemRoot::sandbox(sandbox.path().to_path_buf()).unwrap();
    let checkout = editorial_qa_dir("editorial-dev-tree", VALID.as_bytes());
    let dev = checkout.path().to_path_buf();
    let qa_dir = editorial_qa_dir("editorial-dev-qa", VALID.as_bytes());
    let qa = qa_dir.path().to_path_buf();
    let choose = |qa: Option<&Path>, scope: &Scope, tree: Option<&Path>| {
        EditorialSource::choose(
            &root,
            qa.map(Path::to_path_buf),
            scope,
            tree.map(Path::to_path_buf),
        )
    };

    let source = choose(None, &user_scope(), Some(&dev));
    assert_eq!(source, EditorialSource::dev(dev.clone()));
    assert!(!source.is_qa(), "a dev folder never stops a run");
    assert_eq!(source.file_path(), dev.join(FILE_NAME));
    assert_eq!(source.read().state, State::Present);

    // `--qa-editorial-dir` is explicit: it wins.
    assert_eq!(
        choose(Some(&qa), &user_scope(), Some(&dev)),
        EditorialSource::qa(qa.clone())
    );

    let system = EditorialSource::system(&root);
    // Root never reads a dev tier.
    assert_eq!(choose(None, &Scope::new(0, None), Some(&dev)), system);
    // A release build has no checkout and reads none.
    assert_eq!(choose(None, &user_scope(), None), system);
    assert_eq!(
        crate::i18n::language::as_release_build(|| choose(None, &user_scope(), Some(&dev))),
        system
    );
    // A folder that is not there is not a tier.
    let absent = dev.join("absent");
    assert_eq!(choose(None, &user_scope(), Some(&absent)), system);
}

/// The dev folder gets the QA folder's walk, as the user: a file or folder
/// the group or others can write to, another owner's, or a link is refused
/// (its file is never used, and the system's is not read in its place).
#[test]
fn a_dev_folder_that_is_not_trusted_is_refused() {
    let untrusted = State::Refused(Refused::Fault("untrusted"));
    let dev = |dir: &Path| EditorialSource::dev(dir.to_path_buf()).read().state;

    let dir = editorial_qa_dir("editorial-dev-gw-file", VALID.as_bytes());
    assert_eq!(dev(dir.path()), State::Present);
    chmod(&dir.path().join(FILE_NAME), 0o664);
    assert_eq!(dev(dir.path()), untrusted);

    let dir = editorial_qa_dir("editorial-dev-gw-folder", VALID.as_bytes());
    chmod(dir.path(), 0o775);
    assert_eq!(dev(dir.path()), untrusted);

    let dir = editorial_qa_dir("editorial-dev-link", VALID.as_bytes());
    let elsewhere = editorial_qa_dir("editorial-dev-link-target", VALID.as_bytes());
    fs::remove_file(dir.path().join(FILE_NAME)).unwrap();
    std::os::unix::fs::symlink(elsewhere.path().join(FILE_NAME), dir.path().join(FILE_NAME))
        .unwrap();
    assert_eq!(dev(dir.path()), untrusted);

    let big = editorial_qa_dir("editorial-dev-big", &vec![b' '; FILE_MAX as usize + 1]);
    assert_eq!(dev(big.path()), State::Refused(Refused::Fault("too-large")));
    let text = editorial_qa_dir("editorial-dev-text", b"{\"version\":1,\"entries\":[}");
    assert_eq!(dev(text.path()), State::Refused(Refused::Fault("syntax")));

    let empty = Scratch::new("editorial-dev-missing");
    assert_eq!(dev(empty.path()), State::Missing);

    // A refused dev folder is not the QA kind: no stop, no fallback.
    assert_eq!(
        EditorialSource::dev(empty.path().to_path_buf()).qa_refusal(),
        None
    );
}

/// The dev tree is this checkout's own `hyprnux-store-editorial` folder,
/// the one whose file the package installs, as a plain absolute path the
/// trust walk takes.
#[test]
fn the_dev_tree_is_the_editorial_package_folder_of_this_checkout() {
    let tree = EditorialSource::dev_tree().expect("a test binary has its checkout");
    assert_eq!(
        tree,
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join("hyprnux-store-editorial")
    );
    assert!(tree.join(FILE_NAME).is_file());
    assert!(HelperRoot::sandbox_as_user(&tree).is_some(), "plain path");
    // The package installs this very file.
    match fs::read_to_string(tree.join("PKGBUILD")) {
        Ok(pkgbuild) => assert!(pkgbuild.contains("\"$startdir/editorial.json\"")),
        Err(_) => eprintln!(
            "skipped: hyprnux-store-editorial/PKGBUILD is only in the hyprnux-packages repository"
        ),
    }
}

/// The file `hyprnux-store-editorial` installs is one the reader takes whole,
/// within the size it reads, and one that fills Discover's showcase: a
/// shipped file the store refuses, or an empty one, would leave every install
/// with category posters alone.
#[test]
fn the_shipped_editorial_file_is_read_whole() {
    use crate::ui::discover::showcase::MIN_SHELF;

    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../hyprnux-store-editorial/editorial.json"
    );
    let bytes = fs::read(path).unwrap();
    assert!(bytes.len() as u64 <= FILE_MAX);
    let editorial = match read::parse(&bytes) {
        Ok(editorial) => editorial,
        Err(refused) => panic!("the shipped editorial file is refused: {refused:?}"),
    };
    let count = |kind: EntryKind| {
        editorial
            .entries()
            .iter()
            .filter(|entry| entry.kind == kind)
            .count()
    };
    assert!(count(EntryKind::Featured) >= MIN_SHELF, "too few featured");
    assert!(count(EntryKind::Pick) >= MIN_SHELF, "too few picks");
    assert!(count(EntryKind::Popular) >= MIN_SHELF, "too few popular");
    assert!(!editorial.collections().is_empty(), "no collection");
    for collection in editorial.collections() {
        assert!(
            collection.apps.len() >= MIN_SHELF,
            "collection {} is too short to show",
            collection.id
        );
        assert!(
            collection.title.get(&lang("fr")) != collection.title.get(&lang("en")),
            "collection {} has no French title",
            collection.id
        );
    }
    for entry in editorial
        .entries()
        .iter()
        .filter(|entry| entry.kind == EntryKind::Featured)
    {
        let tagline = entry
            .tagline
            .as_ref()
            .expect("a featured app has a tagline");
        assert!(
            tagline.get(&lang("fr")) != tagline.get(&lang("en")),
            "featured {} has no French tagline",
            entry.id
        );
    }
}

/// The bench's demo file (`--qa-editorial-dir`) stays one the reader takes
/// whole, with three collections.
#[test]
fn the_bench_showcase_file_is_read_whole() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/editorial/showcase/editorial.json"
    );
    let editorial = match read::parse(&fs::read(path).unwrap()) {
        Ok(editorial) => editorial,
        Err(refused) => panic!("the bench's showcase file is refused: {refused:?}"),
    };
    assert_eq!(editorial.collections().len(), 3);
}

/// A showcase: GIMP featured, Firefox popular and the new app picked, with
/// a collection of the three. Nested 6 deep at most, like [`VALID`].
const SHOWCASE: &str = concat!(
    r#"{"version":1,"entries":["#,
    r#"{"id":"org.gimp.GIMP","kind":"featured","sources":[{"pacman":{"repo":"extra","package":"gimp"}}],"tagline":{"en":"Retouch your photos","fr":"Retouchez vos photos"}},"#,
    r#"{"id":"org.mozilla.firefox","kind":"popular","sources":[{"pacman":{"repo":"extra","package":"firefox"}}]},"#,
    r#"{"id":"org.example.New","kind":"pick","sources":[{"pacman":{"repo":"thirdparty","package":"example"}}]}"#,
    r#"],"collections":["#,
    r#"{"id":"to-create","title":{"en":"To create","fr":"Pour créer"},"apps":["org.mozilla.firefox","org.gimp.GIMP","org.example.New"]},"#,
    r#"{"id":"nothing-shows","title":{"en":"Nothing here"},"apps":["org.example.New"]}"#,
    r#"]}"#
);

/// The featured and popular entries fill their shelves in the file's order;
/// a collection shows its apps through their entries' matches, in its own
/// order, and leaves out an app whose entry marked nothing (here the pick
/// on a third party's package) and a collection left with no app.
#[test]
fn featured_popular_and_collections_fill_their_shelves() {
    let editorial = parsed(SHOWCASE);
    assert_eq!(editorial.collections().len(), 2);
    let collection = &editorial.collections()[0];
    assert_eq!(collection.id, "to-create");
    assert_eq!(collection.title.get(&lang("fr")).unwrap(), "Pour créer");
    assert_eq!(collection.title.get(&lang("de")).unwrap(), "To create");

    let snapshot = build(&three_rows(), &three_apps(), &editorial);
    let at = |id: &str| snapshot.by_id[&app(id)];
    let marks = &snapshot.editorial;
    assert_eq!(marks.featured, [at("org.gimp.GIMP")]);
    assert_eq!(marks.popular, [at("org.mozilla.firefox")]);
    assert!(marks.picks.is_empty() && picks(&snapshot).is_empty());
    assert_eq!(marks.collections.len(), 1);
    assert_eq!(marks.collections[0].id, "to-create");
    assert_eq!(
        marks.collections[0].items,
        [at("org.mozilla.firefox"), at("org.gimp.GIMP")]
    );
    assert_eq!(
        marks.matched,
        Matched {
            featured: 1,
            popular: 1,
            collected: 2,
            ..Matched::default()
        }
    );
    assert_eq!(marks.unmatched.len(), 1);
    assert_eq!(marks.unmatched[0].why, Miss::NoSource);
    // A featured app's mark records its own Offering, like a pick's.
    let gimp = &snapshot.items[at("org.gimp.GIMP")].id;
    assert!(marks.matched_offering(gimp, EntryKind::Featured).is_some());
    assert!(marks.matched_offering(gimp, EntryKind::Pick).is_none());
}

/// `count` collections of the one app of [`entries_json`]`(1, "pick")`.
fn collections_json(count: usize) -> String {
    let collections: Vec<String> = (0..count)
        .map(|n| {
            format!(r#"{{"id":"c{n}","title":{{"en":"Title {n}"}},"apps":["org.example.app0"]}}"#)
        })
        .collect();
    let file = entries_json(1, "pick");
    format!(
        r#"{},"collections":[{}]}}"#,
        &file[..file.len() - 1],
        collections.join(",")
    )
}

/// Each case is [`SHOWCASE`] with one fault, or a file past a new bound: the
/// whole file is refused, and nothing shows.
#[test]
fn a_fault_in_the_showcase_refuses_the_whole_file() {
    let swap = |from: &str, to: &str| {
        assert!(SHOWCASE.contains(from), "{from}");
        SHOWCASE.replacen(from, to, 1).into_bytes()
    };
    let apps = r#""apps":["org.mozilla.firefox","org.gimp.GIMP","org.example.New"]"#;
    let many: Vec<String> = (0..COLLECTION_APPS_MAX + 1)
        .map(|_| r#""org.gimp.GIMP""#.to_string())
        .collect();
    let cases: Vec<(&str, Vec<u8>, Refused)> = vec![
        (
            "an unknown collection field",
            swap(
                r#""id":"to-create","#,
                r#""id":"to-create","banner":"b.png","#,
            ),
            Refused::Fault("schema"),
        ),
        (
            "a url in place of an app",
            swap(apps, r#""apps":["https://example.org/app"]"#),
            Refused::Fault("schema"),
        ),
        (
            "an app no entry names",
            swap(apps, r#""apps":["org.example.Other"]"#),
            Refused::Fault("collection-apps"),
        ),
        (
            "an app twice",
            swap(apps, r#""apps":["org.gimp.GIMP","org.gimp.GIMP"]"#),
            Refused::Fault("collection-apps"),
        ),
        (
            "no app",
            swap(apps, r#""apps":[]"#),
            Refused::Fault("collection-apps"),
        ),
        (
            "25 apps",
            swap(apps, &format!(r#""apps":[{}]"#, many.join(","))),
            Refused::Fault("collection-apps"),
        ),
        (
            "an id in capitals",
            swap(r#""id":"to-create""#, r#""id":"To-create""#),
            Refused::Fault("collection-id"),
        ),
        (
            "an id with a slash",
            swap(r#""id":"to-create""#, r#""id":"to/create""#),
            Refused::Fault("collection-id"),
        ),
        (
            "an id ending in a dash",
            swap(r#""id":"to-create""#, r#""id":"to-create-""#),
            Refused::Fault("collection-id"),
        ),
        (
            "an empty id",
            swap(r#""id":"to-create""#, r#""id":"""#),
            Refused::Fault("collection-id"),
        ),
        (
            "an id of 33 bytes",
            swap(
                r#""id":"to-create""#,
                &format!(r#""id":"{}""#, "a".repeat(COLLECTION_ID_MAX + 1)),
            ),
            Refused::Fault("collection-id"),
        ),
        (
            "an id twice",
            swap(r#""id":"nothing-shows""#, r#""id":"to-create""#),
            Refused::Fault("collection-id"),
        ),
        (
            "a title without en",
            swap(r#"{"en":"Nothing here"}"#, r#"{"fr":"Rien ici"}"#),
            Refused::Fault("collection-title"),
        ),
        (
            "a title with a newline",
            swap("Nothing here", r"Nothing\nhere"),
            Refused::Fault("collection-title"),
        ),
        (
            "a title with U+202E",
            swap("Nothing here", "Nothing \u{202E}here"),
            Refused::Fault("collection-title"),
        ),
        (
            "a title of 61 chars",
            swap("Nothing here", &"é".repeat(61)),
            Refused::Fault("collection-title"),
        ),
        (
            "a featured entry with added",
            swap(
                r#""kind":"featured","#,
                r#""kind":"featured","added":"2026-10-01","#,
            ),
            Refused::Fault("added"),
        ),
        (
            "an unknown kind",
            swap(r#""kind":"popular""#, r#""kind":"trending""#),
            Refused::Fault("schema"),
        ),
        (
            "9 featured",
            entries_json(FEATURED_MAX + 1, "featured").into_bytes(),
            Refused::Fault("too-many-featured"),
        ),
        (
            "49 popular",
            entries_json(SHELF_MAX + 1, "popular").into_bytes(),
            Refused::Fault("too-many-popular"),
        ),
        (
            "9 collections",
            collections_json(COLLECTIONS_MAX + 1).into_bytes(),
            Refused::Fault("too-many-collections"),
        ),
    ];
    for (case, bytes, refused) in cases {
        let read = read_qa("editorial-showcase-fault", &bytes);
        assert_eq!(read.state, State::Refused(refused), "{case}");
        assert!(read.editorial.entries().is_empty(), "{case}");
        assert!(read.editorial.collections().is_empty(), "{case}");
        let snapshot = build(&three_rows(), &three_apps(), &read.editorial);
        assert_eq!(snapshot.editorial, Marks::default(), "{case}");
    }
    // The bounds themselves pass.
    for text in [
        SHOWCASE.to_string(),
        entries_json(FEATURED_MAX, "featured"),
        entries_json(SHELF_MAX, "popular"),
        collections_json(COLLECTIONS_MAX),
        String::from_utf8(swap(
            r#""id":"to-create""#,
            &format!(r#""id":"{}""#, "a".repeat(COLLECTION_ID_MAX)),
        ))
        .unwrap(),
    ] {
        assert!(read::parse(text.as_bytes()).is_ok(), "{text}");
    }
}

/// A file without `collections` reads as one with none.
#[test]
fn a_file_without_collections_reads() {
    assert!(parsed(VALID).collections().is_empty());
    assert!(read::parse(br#"{"version":1,"entries":[],"collections":[]}"#).is_ok());
}
