use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

use super::*;
use crate::test_support::{catalog_root, Scratch};

/// A copy of the fixture system's three collections in a scratch folder,
/// for a test to add hostile files next to.
fn copied(scratch: &Scratch) -> PathBuf {
    let dir = scratch.path().join("xml");
    fs::create_dir(&dir).unwrap();
    for name in ["core.xml.gz", "extra.xml.gz", "multilib.xml.gz"] {
        fs::copy(
            catalog_root().swcatalog_xml_dir().join(name),
            dir.join(name),
        )
        .unwrap();
    }
    dir
}

fn read_names(catalog: &SwCatalog) -> Vec<&str> {
    catalog
        .collections
        .iter()
        .map(|(name, _)| name.as_str())
        .collect()
}

fn unread(catalog: &SwCatalog) -> Vec<(&str, &'static str)> {
    catalog
        .unread
        .iter()
        .map(|(name, why)| (name.as_str(), why.kind()))
        .collect()
}

fn fifo(path: &Path) {
    rustix::fs::mknodat(
        rustix::fs::CWD,
        path,
        rustix::fs::FileType::Fifo,
        Mode::RUSR | Mode::WUSR,
        0,
    )
    .unwrap();
}

#[test]
fn the_fixture_folder_gives_its_collections_in_name_order() {
    let catalog = read(&catalog_root());
    assert!(matches!(catalog.state, State::Present));
    assert_eq!(
        read_names(&catalog),
        ["core.xml.gz", "extra.xml.gz", "multilib.xml.gz"]
    );
    assert!(catalog.unread.is_empty());
    let extra = &catalog.collections[1].1;
    assert!(extra
        .components
        .iter()
        .any(|component| component.id.as_str() == "org.mozilla.firefox"));
}

#[test]
fn collection_names_are_plain_repository_names() {
    for good in ["extra.xml.gz", "core.xml", "my_repo-2.xml.gz"] {
        assert!(CollectionName::parse(good).is_some(), "{good}");
    }
    for bad in [
        ".xml.gz",
        "Extra.xml.gz",
        "extra.xml.gz.sig",
        "extra.gz",
        "../extra.xml",
        "a/b.xml",
        "extra .xml",
        "extra.yml",
        "été.xml",
    ] {
        assert!(CollectionName::parse(bad).is_none(), "{bad}");
    }
    let longest = format!("{}.xml", "a".repeat(MAX_STEM_BYTES));
    assert!(CollectionName::parse(&longest).is_some());
    let over = format!("{}.xml", "a".repeat(MAX_STEM_BYTES + 1));
    assert!(CollectionName::parse(&over).is_none());
}

#[test]
fn a_missing_folder_is_missing_and_a_linked_or_file_folder_is_unreadable() {
    let scratch = Scratch::new("swcatalog-folder");
    assert!(matches!(
        read_dir(&scratch.path().join("absent/xml")).state,
        State::Missing
    ));

    // A link to a good folder is refused, never followed.
    let good = copied(&scratch);
    let link = scratch.path().join("linked");
    symlink(&good, &link).unwrap();
    let catalog = read_dir(&link);
    assert!(matches!(
        catalog.state,
        State::Unreadable(ReadError::NotAFolder)
    ));
    assert!(catalog.collections.is_empty());

    // The cheap look agrees, without reading a collection.
    assert!(matches!(folder_state(&good), State::Present));
    assert!(matches!(
        folder_state(&link),
        State::Unreadable(ReadError::NotAFolder)
    ));
    assert!(matches!(
        folder_state(&scratch.path().join("absent")),
        State::Missing
    ));

    let file = scratch.path().join("file");
    fs::write(&file, b"").unwrap();
    assert!(matches!(
        read_dir(&file).state,
        State::Unreadable(ReadError::NotAFolder)
    ));
}

#[test]
fn each_hostile_file_costs_only_itself() {
    let scratch = Scratch::new("swcatalog-hostile");
    let dir = copied(&scratch);
    let outside = scratch.path().join("outside.xml.gz");
    fs::copy(dir.join("multilib.xml.gz"), &outside).unwrap();
    // A link to a good collection: refused, not followed.
    symlink(&outside, dir.join("linked.xml.gz")).unwrap();
    // A fifo nobody writes to: opening it for a read would block for good.
    fifo(&dir.join("fifo.xml"));
    // A folder with a collection's name.
    fs::create_dir(dir.join("folder.xml")).unwrap();
    // Names that are not a collection's are never opened (this one is a
    // fifo too: opening it would hang the test).
    fifo(&dir.join("README"));
    fs::write(dir.join("Extra.XML.GZ"), b"").unwrap();
    // A document refused as a whole.
    fs::write(
        dir.join("broken.xml"),
        b"<?xml version=\"1.0\"?><!DOCTYPE x><components/>",
    )
    .unwrap();

    let catalog = read_dir(&dir);
    assert!(matches!(catalog.state, State::Present));
    assert_eq!(
        read_names(&catalog),
        ["core.xml.gz", "extra.xml.gz", "multilib.xml.gz"]
    );
    assert_eq!(
        unread(&catalog),
        [
            ("Extra.XML.GZ", "bad-name"),
            ("README", "bad-name"),
            ("broken.xml", "doctype"),
            ("fifo.xml", "not-regular-file"),
            ("folder.xml", "not-regular-file"),
            ("linked.xml.gz", "link"),
        ]
    );
}

#[test]
fn a_file_over_the_cap_is_refused_before_it_is_read() {
    let scratch = Scratch::new("swcatalog-cap");
    let dir = copied(&scratch);
    let core = fs::metadata(dir.join("core.xml.gz")).unwrap().len();
    let multilib = fs::metadata(dir.join("multilib.xml.gz")).unwrap().len();
    assert!(core < multilib);
    // A cap between the two sizes: only the larger ones are refused.
    let catalog = read_bounded(&dir, multilib - 1);
    assert_eq!(read_names(&catalog), ["core.xml.gz"]);
    assert_eq!(
        unread(&catalog),
        [
            ("extra.xml.gz", "too-large"),
            ("multilib.xml.gz", "too-large")
        ]
    );
    // At the cap exactly, the file is read.
    let catalog = read_bounded(&dir, multilib);
    assert_eq!(read_names(&catalog), ["core.xml.gz", "multilib.xml.gz"]);
}

#[test]
fn past_the_collection_bound_the_rest_are_listed_and_not_read() {
    let scratch = Scratch::new("swcatalog-many");
    let dir = scratch.path().join("xml");
    fs::create_dir(&dir).unwrap();
    let core = fs::read(catalog_root().swcatalog_xml_dir().join("core.xml.gz")).unwrap();
    for n in 0..=MAX_COLLECTIONS {
        fs::write(dir.join(format!("r{n:02}.xml.gz")), &core).unwrap();
    }
    let catalog = read_dir(&dir);
    assert_eq!(catalog.collections.len(), MAX_COLLECTIONS);
    assert_eq!(
        unread(&catalog),
        [(format!("r{MAX_COLLECTIONS:02}.xml.gz").as_str(), "too-many")]
    );

    // Past the names bound, the folder itself is refused.
    for n in 0..MAX_ENTRIES {
        fs::write(dir.join(format!("junk{n}")), b"").unwrap();
    }
    let catalog = read_dir(&dir);
    assert!(matches!(
        catalog.state,
        State::Unreadable(ReadError::TooManyEntries)
    ));
    assert!(catalog.collections.is_empty());
}

#[test]
fn keeping_one_language_drops_the_others_from_every_component() {
    let mut catalog = read(&catalog_root());
    let fr: Lang = "fr".parse().unwrap();
    let pt: Lang = "pt-BR".parse().unwrap();
    let gimp = |catalog: &SwCatalog| {
        catalog.collections[1]
            .1
            .components
            .iter()
            .find(|c| c.id.as_str() == "org.gimp.GIMP")
            .unwrap()
            .clone()
    };
    let before = gimp(&catalog);
    assert_eq!(
        before.name.get(&pt).map(String::as_str),
        Some("Programa de manipulação de imagem do GNU")
    );
    catalog.retain_language(&fr);
    let after = gimp(&catalog);
    assert_eq!(after.name.get(&fr), before.name.get(&fr));
    assert_eq!(
        after.name.get(&fr).map(String::as_str),
        Some("Éditeur d’image GIMP")
    );
    // The Brazilian name is gone: that lookup now falls back.
    assert_eq!(after.name.get(&pt), after.name.get(&"de".parse().unwrap()));
    assert_ne!(after.name.get(&pt), before.name.get(&pt));
    assert!(after
        .screenshots
        .iter()
        .all(|shot| shot.caption.get(&"de".parse().unwrap())
            == shot.caption.get(&"en".parse().unwrap())));
}

// ---- one named file (a Flatpak remote's `active/`) ---------------------------

/// A hand-written Flathub-shaped collection (the real extract is recorded
/// on the bench): `count` apps, the first one with a local icon
/// under `/x/active/icons` and a second one outside it.
fn remote_xml(count: usize) -> String {
    let mut xml = String::from(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n\
         <components version=\"0.16\" origin=\"flathub\">\n",
    );
    for n in 0..count {
        let icons = if n == 0 {
            "<icon type=\"local\">/x/active/icons/64x64/org.example.App0.png</icon>\
             <icon type=\"local\">/home/x/secret.png</icon>"
        } else {
            ""
        };
        xml.push_str(&format!(
            "<component type=\"desktop-application\"><id>org.example.App{n}</id>\
             <name>App {n}</name><summary>An app that does one thing well</summary>\
             <bundle type=\"flatpak\">app/org.example.App{n}/x86_64/stable</bundle>\
             {icons}</component>\n"
        ));
    }
    xml.push_str("</components>\n");
    xml
}

/// A folder holding `appstream.xml.gz` made of `xml`, `0755` and `0644`
/// whatever the umask, opened as the caller of `read_named` has it.
fn active_folder(scratch: &Scratch, xml: &str) -> (PathBuf, OwnedFd) {
    let dir = scratch.path().join("active");
    fs::create_dir(&dir).unwrap();
    chmod(&dir, 0o755);
    let file = dir.join("appstream.xml.gz");
    fs::write(&file, crate::test_support::db::gzip(xml.as_bytes())).unwrap();
    chmod(&file, 0o644);
    let fd = rustix::fs::open(
        &dir,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .unwrap();
    (dir, fd)
}

fn chmod(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

fn uid() -> u32 {
    rustix::process::geteuid().as_raw()
}

fn unlimited() -> RetainedBudget {
    RetainedBudget::new(usize::MAX)
}

/// The Flatpak tree numbered `read`, and `dir` as the one folder a local
/// icon may be in.
fn flatpak_origin(read: u64, dir: &str) -> Origin {
    Origin::new([appstream::IconDir::new(dir).unwrap()]).in_tree(IconTree::Flatpak(read))
}

#[test]
fn a_named_file_is_read_in_the_callers_tree_with_the_callers_icon_folder() {
    let scratch = Scratch::new("swcatalog-named");
    let (_, folder) = active_folder(&scratch, &remote_xml(2));
    let collection = read_named(
        &folder,
        "appstream.xml.gz",
        &flatpak_origin(7, "/x/active/icons"),
        uid(),
        &mut unlimited(),
    )
    .unwrap();
    assert_eq!(collection.tree, IconTree::Flatpak(7));
    assert_eq!(collection.components.len(), 2);
    assert_eq!(collection.truncated, None);
    // The folder the caller trusts keeps its icon; `/home/x/secret.png`
    // (outside the trusted folders) is dropped, whatever the file says.
    assert_eq!(collection.components[0].icons.len(), 1);
    assert_eq!(collection.dropped(appstream::DropReason::IconPath), 1);

    // A caller that trusts no folder keeps no local icon.
    let none = read_named(
        &folder,
        "appstream.xml.gz",
        &Origin::default().in_tree(IconTree::Flatpak(8)),
        uid(),
        &mut unlimited(),
    )
    .unwrap();
    assert!(none.components[0].icons.is_empty());
    assert_eq!(none.dropped(appstream::DropReason::IconPath), 2);
}

#[test]
fn a_name_that_is_not_a_collection_s_is_refused_before_it_is_opened() {
    let scratch = Scratch::new("swcatalog-named-name");
    let (dir, folder) = active_folder(&scratch, &remote_xml(1));
    // A fifo under a name the folder would not accept: opening it would hang.
    fifo(&dir.join("README"));
    for name in [
        "",
        "../appstream.xml.gz",
        "a/b.xml.gz",
        "Appstream.xml.gz",
        "appstream.txt",
        "README",
    ] {
        let why =
            read_named(&folder, name, &Origin::default(), uid(), &mut unlimited()).unwrap_err();
        assert_eq!(why.kind(), "bad-name", "{name:?}");
    }
}

#[test]
fn a_named_file_that_is_hostile_costs_nothing_but_itself() {
    let scratch = Scratch::new("swcatalog-named-hostile");
    let (dir, folder) = active_folder(&scratch, &remote_xml(1));
    let good = dir.join("appstream.xml.gz");
    // A link to a good collection: refused, not followed.
    symlink(&good, dir.join("linked.xml.gz")).unwrap();
    // A fifo nobody writes to: refused, never waited on.
    fifo(&dir.join("fifo.xml.gz"));
    // A folder with a collection's name.
    fs::create_dir(dir.join("folder.xml.gz")).unwrap();
    chmod(&dir.join("folder.xml.gz"), 0o755);
    // A document refused as a whole.
    fs::write(
        dir.join("broken.xml"),
        b"<?xml version=\"1.0\"?><!DOCTYPE x><components/>",
    )
    .unwrap();
    chmod(&dir.join("broken.xml"), 0o644);
    for (name, kind) in [
        ("linked.xml.gz", "link"),
        ("fifo.xml.gz", "not-regular-file"),
        ("folder.xml.gz", "not-regular-file"),
        ("broken.xml", "doctype"),
    ] {
        let why =
            read_named(&folder, name, &Origin::default(), uid(), &mut unlimited()).unwrap_err();
        assert_eq!(why.kind(), kind, "{name}");
    }
    // A name that is not there.
    let absent = read_named(
        &folder,
        "absent.xml.gz",
        &Origin::default(),
        uid(),
        &mut unlimited(),
    )
    .unwrap_err();
    assert!(matches!(
        absent,
        ReadError::Io(std::io::ErrorKind::NotFound)
    ));
    // And the good one is still read.
    assert!(read_named(
        &folder,
        "appstream.xml.gz",
        &Origin::default(),
        uid(),
        &mut unlimited()
    )
    .is_ok());
}

#[test]
fn a_named_file_of_another_owner_or_open_to_others_is_refused() {
    let scratch = Scratch::new("swcatalog-named-owner");
    let (dir, folder) = active_folder(&scratch, &remote_xml(1));
    let read = |owner: u32| {
        read_named(
            &folder,
            "appstream.xml.gz",
            &Origin::default(),
            owner,
            &mut unlimited(),
        )
    };
    // Another owner than the file's (the one a test can simulate).
    assert_eq!(read(uid() + 1).unwrap_err().kind(), "not-owned");
    assert!(read(uid()).is_ok());
    // Writable by the group, then by others.
    for mode in [0o664, 0o646, 0o666] {
        chmod(&dir.join("appstream.xml.gz"), mode);
        assert_eq!(read(uid()).unwrap_err().kind(), "not-owned", "{mode:o}");
    }
    chmod(&dir.join("appstream.xml.gz"), 0o644);
    assert!(read(uid()).is_ok());
}

#[test]
fn a_named_file_is_counted_against_the_budget_it_is_given() {
    let scratch = Scratch::new("swcatalog-named-budget");
    let (_, folder) = active_folder(&scratch, &remote_xml(50));
    let read = |budget: &mut RetainedBudget| {
        read_named(
            &folder,
            "appstream.xml.gz",
            &Origin::default(),
            uid(),
            budget,
        )
        .unwrap()
    };

    // Counted: what it keeps is taken from the budget.
    let mut whole = unlimited();
    let all = read(&mut whole);
    assert_eq!(all.components.len(), 50);
    assert_eq!(all.truncated, None);
    let kept = whole.used();
    assert!(kept > 0);

    // Nothing fits in nothing: no component, and a truncation that says why.
    let mut empty = RetainedBudget::new(0);
    let none = read(&mut empty);
    assert!(none.components.is_empty());
    assert_eq!(none.truncated, Some(appstream::Truncation::Budget));
    assert_eq!(empty.used(), 0);

    // The budget is shared: exactly what one read keeps, and a second read
    // finds it spent.
    let mut shared = RetainedBudget::new(kept);
    assert_eq!(read(&mut shared).components.len(), 50);
    let second = read(&mut shared);
    assert!(second.components.is_empty());
    assert_eq!(second.truncated, Some(appstream::Truncation::Budget));
    assert_eq!(shared.used(), kept);
}
