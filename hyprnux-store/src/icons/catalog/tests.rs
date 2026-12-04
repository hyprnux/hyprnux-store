//! The catalog icon resolver's tests. Each builds its own trust root in a
//! scratch folder (`tests/fixtures/swcatalog/icons` copied there, then
//! hostile entries made at run time) and trusts the test's own uid, the one
//! owner a test can give its files; no test reads the real `/usr/share`
//! (`CatalogIcons::trusting` refuses a folder outside the scratch root).

use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};

use hyprnux_icons::{Drawn, JxlRefusal, ResolvedIcon};
use rustix::fs::{FileType, Mode, CWD};

use super::*;
use crate::catalog::appstream::{IconName, IconTree, OriginName};
use crate::test_support::{fixtures_dir, Scratch};

const EXTRA: &str = "archlinux-arch-extra";
const GENERATION: u64 = 0;

/// The fixture icons under `<scratch>/usr/share/swcatalog/icons`, every
/// folder `0755` and every file `0644`.
fn sandbox(label: &str) -> (Scratch, SystemRoot) {
    let scratch = Scratch::new(label);
    let root = SystemRoot::sandbox(scratch.path()).unwrap();
    copy_tree(
        &fixtures_dir().join("swcatalog/icons"),
        &root.swcatalog_icons_dir(),
    );
    (scratch, root)
}

fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    chmod(to, 0o755);
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), &target).unwrap();
            chmod(&target, 0o644);
        }
    }
}

fn chmod(path: &Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

fn uid() -> u32 {
    rustix::process::geteuid().as_raw()
}

/// The resolver over `root`, trusting this test's files.
fn catalog(root: &SystemRoot) -> CatalogIcons {
    CatalogIcons::trusting(root, uid())
}

/// `<root>/…/icons/<origin>/<size>`.
fn folder(root: &SystemRoot, origin: &str, size: &str) -> PathBuf {
    root.swcatalog_icons_dir().join(origin).join(size)
}

/// One component's cached icons: `(name, side, scale)` each.
fn icons(origin: &str, declared: &[(&str, u32, u32)]) -> CachedIcons {
    CachedIcons {
        tree: IconTree::System,
        origin: OriginName::new(origin).unwrap(),
        icons: declared
            .iter()
            .map(|&(name, side, scale)| CachedIcon {
                name: IconName::new(name).unwrap(),
                width: side,
                height: side,
                scale,
            })
            .collect(),
    }
}

/// GIMP as the fixture catalog declares it: 48, 64 and 128 px.
fn gimp() -> CachedIcons {
    icons(
        EXTRA,
        &[
            ("gimp_gimp.jxl", 48, 1),
            ("gimp_gimp.jxl", 64, 1),
            ("gimp_gimp.jxl", 128, 1),
        ],
    )
}

fn fixture_bytes(size: &str, name: &str) -> Vec<u8> {
    fs::read(
        fixtures_dir()
            .join("swcatalog/icons")
            .join(EXTRA)
            .join(size)
            .join(name),
    )
    .unwrap()
}

/// The side of the JPEG XL file `resolved` is, and its bytes.
fn jxl(resolved: Option<ResolvedIcon>) -> (u32, Vec<u8>) {
    match resolved {
        Some(ResolvedIcon::Jxl(icon)) => (icon.side(), icon.bytes().to_vec()),
        other => panic!("not a JPEG XL icon: {other:?}"),
    }
}

/// What `catalog` refused, as `(word, count)`.
fn refused(catalog: &CatalogIcons) -> Vec<(&'static str, u64)> {
    catalog
        .refusals()
        .into_iter()
        .map(|(reason, count)| (reason.word(), count))
        .collect()
}

/// `name` declared at 64 px under `EXTRA`, looked up at 64 px.
fn lookup_64(catalog: &CatalogIcons, name: &str) -> Option<ResolvedIcon> {
    catalog.resolve(&icons(EXTRA, &[(name, 64, 1)]), 64, GENERATION)
}

// ---- the pick ---------------------------------------------------------

#[test]
fn the_pick_is_the_smallest_at_or_above_the_side_then_the_largest_below() {
    let declared = icons(
        EXTRA,
        &[
            ("a.jxl", 48, 1),
            ("a.jxl", 64, 1),
            ("a.jxl", 128, 1),
            ("a.jxl", 48, 2),
            ("a.jxl", 64, 2),
        ],
    );
    let order = |side| -> Vec<&'static str> {
        pick(&declared, side)
            .into_iter()
            .map(|(folder, ..)| folder)
            .collect()
    };
    // A tile's 112 px: the two 128 px sizes (scale 1 first), then the
    // ones below it from the largest (`48x48@2` is 96 px).
    assert_eq!(
        order(112),
        ["128x128", "64x64@2", "48x48@2", "64x64", "48x48"]
    );
    // Exactly 128 px, the same.
    assert_eq!(order(128)[..2], ["128x128", "64x64@2"]);
    // Nothing large enough: the largest first.
    assert_eq!(
        order(512),
        ["128x128", "64x64@2", "48x48@2", "64x64", "48x48"]
    );
    // A row's 80 px: 96, then 128, then down.
    assert_eq!(
        order(80),
        ["48x48@2", "128x128", "64x64@2", "64x64", "48x48"]
    );
    assert_eq!(order(1)[0], "48x48");
}

#[test]
fn a_size_outside_the_closed_list_or_not_square_is_never_tried() {
    let mut declared = icons(
        EXTRA,
        &[("a.jxl", 32, 1), ("a.jxl", 256, 1), ("a.jxl", 64, 3)],
    );
    declared.icons.push(CachedIcon {
        name: IconName::new("a.jxl").unwrap(),
        width: 64,
        height: 48,
        scale: 1,
    });
    assert!(pick(&declared, 64).is_empty());
    // The same folder declared twice is tried once.
    let twice = icons(EXTRA, &[("a.jxl", 64, 1), ("b.jxl", 64, 1)]);
    let picked = pick(&twice, 64);
    assert_eq!(picked.len(), 1);
    assert_eq!(picked[0].2.name.as_str(), "a.jxl");
}

// ---- found ------------------------------------------------------------

#[test]
fn a_declared_icon_is_read_from_its_origin_at_the_size_picked() {
    let (_scratch, root) = sandbox("catalog-found");
    let catalog = catalog(&root);
    for (side, size, pixels) in [
        (112, "128x128", 128),
        (128, "128x128", 128),
        (64, "64x64", 64),
        (40, "48x48", 48),
        (300, "128x128", 128),
    ] {
        let (found, bytes) = jxl(catalog.resolve(&gimp(), side, GENERATION));
        assert_eq!(found, pixels, "at {side}");
        assert_eq!(bytes, fixture_bytes(size, "gimp_gimp.jxl"), "at {side}");
    }
    assert!(catalog.refusals().is_empty());
}

#[test]
fn a_found_icon_is_drawn_at_the_side_asked() {
    let (_scratch, root) = sandbox("catalog-drawn");
    let catalog = catalog(&root);
    let file = catalog.resolve(&gimp(), 112, GENERATION).unwrap();
    let bitmap = hyprnux_icons::render(&file, 112).bitmap().expect("drawn");
    assert_eq!((bitmap.width, bitmap.height), (112, 112));
    // A PNG one too.
    let png = lookup_64(&catalog, "hyprnux-test_dot.png").unwrap();
    assert!(matches!(png, ResolvedIcon::Png(_)));
    let bitmap = hyprnux_icons::render(&png, 80).bitmap().expect("drawn");
    assert_eq!((bitmap.width, bitmap.height), (80, 80));
    assert!(catalog.refusals().is_empty());
}

#[test]
fn a_missing_size_or_file_tries_the_next_declared_one() {
    let (_scratch, root) = sandbox("catalog-next");
    let catalog = catalog(&root);
    // VLC declares three sizes; only 64x64 is there.
    let vlc = icons(
        EXTRA,
        &[
            ("vlc_vlc.jxl", 48, 1),
            ("vlc_vlc.jxl", 64, 1),
            ("vlc_vlc.jxl", 128, 1),
        ],
    );
    for side in [112, 40, 300] {
        let (found, _) = jxl(catalog.resolve(&vlc, side, GENERATION));
        assert_eq!(found, 64, "at {side}");
    }
    // `@2` folders are declared and never shipped: a missing folder.
    let at_two = icons(EXTRA, &[("gimp_gimp.jxl", 64, 2), ("gimp_gimp.jxl", 48, 1)]);
    assert_eq!(jxl(catalog.resolve(&at_two, 112, GENERATION)).0, 48);
    // Nothing found anywhere: none, and no refusal.
    assert!(lookup_64(&catalog, "nowhere.jxl").is_none());
    assert!(catalog.refusals().is_empty());
}

#[test]
fn another_origin_s_file_is_never_found() {
    let (_scratch, root) = sandbox("catalog-origin");
    let other = folder(&root, "archlinux-arch-core", "64x64");
    fs::create_dir_all(&other).unwrap();
    chmod(other.parent().unwrap(), 0o755);
    chmod(&other, 0o755);
    fs::write(
        other.join("core-only.jxl"),
        fixture_bytes("64x64", "vlc_vlc.jxl"),
    )
    .unwrap();
    chmod(&other.join("core-only.jxl"), 0o644);
    let catalog = catalog(&root);
    // The extra collection's component is never looked for under core.
    assert!(lookup_64(&catalog, "core-only.jxl").is_none());
    // And core's never under extra, though extra has a file of the name.
    let core_gimp = icons("archlinux-arch-core", &[("gimp_gimp.jxl", 64, 1)]);
    assert!(catalog.resolve(&core_gimp, 64, GENERATION).is_none());
    // An origin with no folder at all.
    let unknown = icons("archlinux-arch-unknown", &[("gimp_gimp.jxl", 64, 1)]);
    assert!(catalog.resolve(&unknown, 64, GENERATION).is_none());
    assert!(catalog.refusals().is_empty());
}

#[test]
fn no_trust_root_is_no_icon_and_no_refusal() {
    let scratch = Scratch::new("catalog-no-root");
    let root = SystemRoot::sandbox(scratch.path()).unwrap();
    let catalog = catalog(&root);
    assert!(catalog.resolve(&gimp(), 64, GENERATION).is_none());
    assert!(catalog.refusals().is_empty());
    assert!(CatalogIcons::none()
        .resolve(&gimp(), 64, GENERATION)
        .is_none());
}

#[test]
#[should_panic(expected = "tests read a sandbox under")]
fn a_test_cannot_read_the_real_catalog_icons() {
    CatalogIcons::trusting(&SystemRoot::sandbox("/").unwrap(), uid());
}

// ---- refused: the trust root --------------------------------------------

#[test]
fn a_root_another_user_owns_turns_catalog_icons_off_counted_once() {
    let (_scratch, root) = sandbox("catalog-not-owner");
    // Root's own files, as a test sees them: an owner it is not.
    let catalog = CatalogIcons::trusting(&root, uid() + 1);
    assert!(catalog.resolve(&gimp(), 64, GENERATION).is_none());
    // Off for the generation: the root is not opened again, so not counted
    // again.
    assert!(catalog.resolve(&gimp(), 128, GENERATION).is_none());
    assert_eq!(refused(&catalog), [("not-owner", 1)]);
    // A new generation checks it again.
    assert!(catalog.resolve(&gimp(), 64, GENERATION + 1).is_none());
    assert_eq!(refused(&catalog), [("not-owner", 2)]);
}

#[test]
fn a_writable_root_turns_catalog_icons_off() {
    let (_scratch, root) = sandbox("catalog-root-writable");
    chmod(&root.swcatalog_icons_dir(), 0o757);
    let catalog = catalog(&root);
    assert!(catalog.resolve(&gimp(), 64, GENERATION).is_none());
    assert!(catalog.resolve(&gimp(), 64, GENERATION).is_none());
    assert_eq!(refused(&catalog), [("writable", 1)]);
}

#[test]
fn a_linked_root_is_refused() {
    let (scratch, root) = sandbox("catalog-root-link");
    let icons_dir = root.swcatalog_icons_dir();
    let moved = scratch.path().join("elsewhere");
    fs::rename(&icons_dir, &moved).unwrap();
    symlink(&moved, &icons_dir).unwrap();
    let catalog = catalog(&root);
    assert!(catalog.resolve(&gimp(), 64, GENERATION).is_none());
    assert_eq!(refused(&catalog), [("link", 1)]);
}

#[test]
fn the_root_is_opened_once_per_generation() {
    let (scratch, root) = sandbox("catalog-root-once");
    let catalog = catalog(&root);
    assert!(catalog.resolve(&gimp(), 64, GENERATION).is_some());
    // Replaced under it: the generation keeps the folder it checked.
    let icons_dir = root.swcatalog_icons_dir();
    fs::rename(&icons_dir, scratch.path().join("old")).unwrap();
    assert!(catalog.resolve(&gimp(), 64, GENERATION).is_some());
    // The next one opens the path again, and finds nothing there.
    assert!(catalog.resolve(&gimp(), 64, GENERATION + 1).is_none());
    assert!(catalog.refusals().is_empty());
}

// ---- refused: folders ---------------------------------------------------

#[test]
fn a_linked_origin_or_size_folder_is_refused() {
    let (_scratch, root) = sandbox("catalog-folder-link");
    let icons_dir = root.swcatalog_icons_dir();
    symlink(EXTRA, icons_dir.join("linked-origin")).unwrap();
    let catalog = catalog(&root);
    let linked = icons("linked-origin", &[("gimp_gimp.jxl", 64, 1)]);
    assert!(catalog.resolve(&linked, 64, GENERATION).is_none());
    assert_eq!(refused(&catalog), [("link", 1)]);

    // A size folder that is a link: the lookup ends there, though a
    // smaller size would have been found.
    let extra = icons_dir.join(EXTRA);
    fs::rename(extra.join("128x128"), extra.join("real-128")).unwrap();
    symlink("real-128", extra.join("128x128")).unwrap();
    let catalog = CatalogIcons::trusting(&root, uid());
    assert!(catalog.resolve(&gimp(), 112, GENERATION).is_none());
    assert_eq!(refused(&catalog), [("link", 1)]);
}

#[test]
fn a_group_writable_size_folder_is_refused() {
    let (_scratch, root) = sandbox("catalog-folder-writable");
    chmod(&folder(&root, EXTRA, "128x128"), 0o775);
    let catalog = catalog(&root);
    // Refused, and not passed over for the 64 px one.
    assert!(catalog.resolve(&gimp(), 112, GENERATION).is_none());
    assert_eq!(refused(&catalog), [("writable", 1)]);
}

#[test]
fn a_file_where_a_folder_should_be_is_refused() {
    let (_scratch, root) = sandbox("catalog-folder-file");
    fs::write(root.swcatalog_icons_dir().join(EXTRA).join("64x64@2"), b"x").unwrap();
    let catalog = catalog(&root);
    let at_two = icons(EXTRA, &[("gimp_gimp.jxl", 64, 2), ("gimp_gimp.jxl", 48, 1)]);
    assert!(catalog.resolve(&at_two, 112, GENERATION).is_none());
    assert_eq!(refused(&catalog), [("not-regular-file", 1)]);
}

// ---- refused: files -----------------------------------------------------

#[test]
fn a_linked_file_is_refused_and_ends_the_lookup() {
    let (scratch, root) = sandbox("catalog-file-link");
    let size = folder(&root, EXTRA, "64x64");
    symlink("gimp_gimp.jxl", size.join("linked.jxl")).unwrap();
    let catalog = catalog(&root);
    // 64 px is linked; the 48 px file is real and never tried.
    let declared = icons(EXTRA, &[("linked.jxl", 64, 1), ("gimp_gimp.jxl", 48, 1)]);
    assert!(catalog.resolve(&declared, 64, GENERATION).is_none());
    assert_eq!(refused(&catalog), [("link", 1)]);
    // One out of the trust root, by an absolute path.
    let outside = scratch.path().join("outside.jxl");
    fs::copy(size.join("gimp_gimp.jxl"), &outside).unwrap();
    symlink(&outside, size.join("escape.jxl")).unwrap();
    assert!(lookup_64(&catalog, "escape.jxl").is_none());
    assert_eq!(refused(&catalog), [("link", 2)]);
}

#[test]
fn a_fifo_is_refused_without_blocking() {
    let (_scratch, root) = sandbox("catalog-fifo");
    let fifo = folder(&root, EXTRA, "64x64").join("fifo.jxl");
    rustix::fs::mknodat(CWD, &fifo, FileType::Fifo, Mode::from_raw_mode(0o644), 0).unwrap();
    let catalog = catalog(&root);
    // Opened without blocking (no writer ever comes), then refused.
    assert!(lookup_64(&catalog, "fifo.jxl").is_none());
    assert_eq!(refused(&catalog), [("not-regular-file", 1)]);
}

#[test]
fn a_folder_named_like_an_icon_is_refused() {
    let (_scratch, root) = sandbox("catalog-file-dir");
    let dir = folder(&root, EXTRA, "64x64").join("dir.jxl");
    fs::create_dir(&dir).unwrap();
    chmod(&dir, 0o755);
    let catalog = catalog(&root);
    assert!(lookup_64(&catalog, "dir.jxl").is_none());
    assert_eq!(refused(&catalog), [("not-regular-file", 1)]);
}

#[test]
fn a_writable_file_is_refused() {
    let (_scratch, root) = sandbox("catalog-file-writable");
    chmod(&folder(&root, EXTRA, "64x64").join("vlc_vlc.jxl"), 0o646);
    let catalog = catalog(&root);
    assert!(lookup_64(&catalog, "vlc_vlc.jxl").is_none());
    assert_eq!(refused(&catalog), [("writable", 1)]);
}

#[test]
fn a_file_over_the_cap_is_refused_and_one_at_it_is_read() {
    let (_scratch, root) = sandbox("catalog-file-large");
    let size = folder(&root, EXTRA, "64x64");
    let mut at_cap = fixture_bytes("64x64", "vlc_vlc.jxl");
    at_cap.resize(MAX_FILE_BYTES as usize, 0);
    fs::write(size.join("at-cap.jxl"), &at_cap).unwrap();
    let mut over = at_cap.clone();
    over.push(0);
    fs::write(size.join("over.jxl"), &over).unwrap();
    let catalog = catalog(&root);
    assert_eq!(jxl(lookup_64(&catalog, "at-cap.jxl")).1.len(), at_cap.len());
    assert!(lookup_64(&catalog, "over.jxl").is_none());
    assert_eq!(refused(&catalog), [("too-large", 1)]);
}

#[test]
fn a_name_of_another_format_is_refused_before_any_open() {
    let (_scratch, root) = sandbox("catalog-extension");
    let size = folder(&root, EXTRA, "64x64");
    fs::write(size.join("vector.svg"), b"<svg/>").unwrap();
    let catalog = catalog(&root);
    assert!(lookup_64(&catalog, "vector.svg").is_none());
    // Not there at all: refused all the same, on the name alone.
    assert!(lookup_64(&catalog, "absent.webp").is_none());
    assert_eq!(refused(&catalog), [("bad-extension", 2)]);
}

#[test]
fn bytes_that_are_not_the_extension_s_format_are_refused() {
    let (_scratch, root) = sandbox("catalog-signature");
    let size = folder(&root, EXTRA, "64x64");
    let png = fixture_bytes("64x64", "hyprnux-test_dot.png");
    let jpeg_xl = fixture_bytes("64x64", "vlc_vlc.jxl");
    fs::write(size.join("png-inside.jxl"), &png).unwrap();
    fs::write(size.join("jxl-inside.png"), &jpeg_xl).unwrap();
    let catalog = catalog(&root);
    assert!(lookup_64(&catalog, "png-inside.jxl").is_none());
    assert!(lookup_64(&catalog, "jxl-inside.png").is_none());
    assert_eq!(refused(&catalog), [("bad-signature", 2)]);
}

// ---- refused: the drawing ----------------------------------------------

/// `bytes` as `<size>/drawn.jxl` under `EXTRA`, looked up and drawn (by
/// the drawing `render_bounded` runs on its worker, with no clock), which
/// must refuse it; its refusal is counted, and the resolver returned for
/// its counts.
fn drawn_refused(label: &str, size: (&str, u32), bytes: &[u8]) -> CatalogIcons {
    let (_scratch, root) = sandbox(label);
    let path = folder(&root, EXTRA, size.0).join("drawn.jxl");
    fs::write(&path, bytes).unwrap();
    let catalog = catalog(&root);
    let file = catalog
        .resolve(
            &icons(EXTRA, &[("drawn.jxl", size.1, 1)]),
            size.1,
            GENERATION,
        )
        .expect("read");
    let Drawn::Refused(refusal) = hyprnux_icons::render(&file, 112) else {
        panic!("the drawing refuses it");
    };
    catalog.drawing_refused(refusal);
    catalog
}

#[test]
fn an_image_of_another_side_than_its_folder_s_is_refused() {
    let vlc_64 = fixture_bytes("64x64", "vlc_vlc.jxl");
    let catalog = drawn_refused("catalog-wrong-side", ("128x128", 128), &vlc_64);
    assert_eq!(refused(&catalog), [("bad-header", 1)]);
}

#[test]
fn an_animated_or_icc_image_is_refused() {
    for (label, file) in [
        ("catalog-animated", "animated-64.jxl"),
        ("catalog-icc", "icc-64.jxl"),
    ] {
        let bytes = fs::read(
            Path::new(hyprnux_icons::test_data::FIXTURES)
                .join("jxl")
                .join(file),
        )
        .unwrap();
        let catalog = drawn_refused(label, ("64x64", 64), &bytes);
        assert_eq!(refused(&catalog), [("bad-header", 1)], "{file}");
    }
}

#[test]
fn a_truncated_image_is_a_decode_refusal() {
    let vlc_64 = fixture_bytes("64x64", "vlc_vlc.jxl");
    let catalog = drawn_refused(
        "catalog-truncated",
        ("64x64", 64),
        &vlc_64[..vlc_64.len() / 2],
    );
    assert_eq!(refused(&catalog), [("decode", 1)]);
}

#[test]
fn a_drawing_refusal_is_counted_under_its_own_reason() {
    let catalog = CatalogIcons::none();
    catalog.drawing_refused(JxlRefusal::Decode);
    catalog.drawing_refused(JxlRefusal::BadHeader);
    catalog.drawing_refused(JxlRefusal::Decode);
    assert_eq!(refused(&catalog), [("bad-header", 1), ("decode", 2)]);
}
