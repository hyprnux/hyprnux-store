//! Icons: the security condition on local paths, and the other kinds.

use super::*;
use crate::catalog::Kind;

// Icons: the security condition.

#[test]
fn a_local_icon_outside_the_trusted_folders_is_refused() {
    let trusted = Origin::new([IconDir::new("/usr/share/swcatalog/icons").unwrap()]);
    // A path outside the trusted folders, and one deeper than the trusted folder.
    for path in [
        "/home/x/secret.png",
        "/home/x/.local/share/icons/secret.png",
    ] {
        let xml = one(&format!("<icon type=\"local\">{path}</icon>"));
        for origin in [&Origin::default(), &trusted] {
            let collection = parse(xml.as_bytes(), origin).unwrap();
            assert!(collection.components[0].icons.is_empty(), "{path}");
            assert_eq!(collection.dropped, [(DropReason::IconPath, 1)], "{path}");
        }
    }
}

#[test]
fn a_local_icon_is_a_trusted_folder_and_a_plain_relative_path() {
    let origin = Origin::new([
        IconDir::new("/usr/share/swcatalog/icons/").unwrap(),
        IconDir::new("/var/lib/flatpak/appstream/flathub/x86_64/active/icons").unwrap(),
    ]);
    let read_icon = |path: &str| {
        let xml = one(&format!("<icon type=\"local\" width=\"64\">{path}</icon>"));
        let collection = parse(xml.as_bytes(), &origin).unwrap();
        collection.components[0].icons.first().cloned()
    };
    let Some(Icon::Local(LocalIcon {
        dir, path, width, ..
    })) = read_icon("/usr/share/swcatalog/icons//./64x64/x.png")
    else {
        panic!("refused");
    };
    assert_eq!(
        dir.path(),
        std::path::Path::new("/usr/share/swcatalog/icons/")
    );
    assert_eq!(path.as_str(), "64x64/x.png");
    assert_eq!(path.parts().collect::<Vec<_>>(), ["64x64", "x.png"]);
    assert_eq!(width, Some(64));
    assert!(matches!(
        read_icon("/var/lib/flatpak/appstream/flathub/x86_64/active/icons/128x128/y.png"),
        Some(Icon::Local(_))
    ));
    for refused in [
        // A `..` anywhere, even one that would land back inside.
        "/usr/share/swcatalog/icons/../../../../home/x/secret.png",
        "/usr/share/swcatalog/icons/64x64/../64x64/x.png",
        // A sibling whose name starts like the folder's.
        "/usr/share/swcatalog/icons-evil/x.png",
        // The folder itself, and a relative path.
        "/usr/share/swcatalog/icons",
        "usr/share/swcatalog/icons/x.png",
        "x.png",
        "",
        // Deeper than LOCAL_PARTS_MAX.
        "/usr/share/swcatalog/icons/1/2/3/4/5/6/7/8/x.png",
    ] {
        assert_eq!(read_icon(refused), None, "{refused}");
    }
}

#[test]
fn a_trusted_folder_must_be_absolute_and_plain() {
    for refused in [
        "/",
        "//",
        "relative/icons",
        "/usr/../etc",
        "/usr/./share",
        "/a//b",
        "",
    ] {
        assert!(IconDir::new(refused).is_err(), "{refused}");
    }
}

#[test]
fn stock_and_cached_icons_are_one_plain_name() {
    let (component, collection) = only(&one("<icon type=\"stock\">firefox</icon>\
         <icon type=\"stock\">/usr/share/pixmaps/x.png</icon>\
         <icon type=\"stock\">apps/x</icon>\
         <icon type=\"stock\">..</icon>\
         <icon type=\"cached\" width=\"64\" height=\"64\">../../x.png</icon>\
         <icon type=\"cached\" width=\"64\" height=\"64\">ok.png</icon>\
         <icon type=\"cached\" width=\"64\">no-height.png</icon>\
         <icon type=\"cached\" width=\"64\" height=\"64\" scale=\"0\">zero-scale.png</icon>\
         <icon type=\"cached\" width=\"16385\" height=\"64\">too-wide.png</icon>\
         <icon type=\"cached\" width=\"64\" height=\"64\" scale=\"9\">big-scale.png</icon>\
         <icon type=\"cached\" width=\"+64\" height=\"64\">signed.png</icon>\
         <icon type=\"theme\">unknown-type</icon>\
         <icon type=\"remote\">https://example.invalid/x.png</icon>"));
    assert_eq!(
        component.icons,
        [
            Icon::Stock(IconName::new("firefox").unwrap()),
            Icon::Cached(CachedIcon {
                name: IconName::new("ok.png").unwrap(),
                width: 64,
                height: 64,
                scale: 1
            }),
            Icon::Remote(RemoteIcon {
                url: RawUrl::new("https://example.invalid/x.png".into()),
                width: None,
                height: None
            }),
        ]
    );
    assert_eq!(
        collection.dropped,
        [(DropReason::IconName, 4), (DropReason::IconShape, 6)]
    );
}

#[test]
fn a_scaled_cached_icon_names_its_scale_folder() {
    let extra = arch("extra");
    let cantarell = find(&extra, "org.gnome.cantarell");
    assert_eq!(cantarell.kind.catalog_kind(), Kind::System);
    let paths: Vec<String> = cantarell
        .icons
        .iter()
        .filter_map(|icon| match icon {
            Icon::Cached(cached) => Some(cached.relative_path()),
            _ => None,
        })
        .collect();
    assert!(paths.contains(&"48x48@2/cantarell-fonts_cantarell-regular.jxl".to_string()));
    // Remote icons are kept as written, a path relative to a base URL the
    // collection does not carry.
    assert!(cantarell.icons.iter().any(|icon| matches!(
        icon,
        Icon::Remote(remote) if remote.url.as_str().starts_with("org/gnome/cantarell/")
    )));
}
