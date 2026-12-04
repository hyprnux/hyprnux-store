//! What the optional AUR building package (`hyprnux-store-aurbuild`) ships,
//! read from its PKGBUILD function. These tests read
//! `package_hyprnux-store-aurbuild`, which the PKGBUILD does not define, so
//! they are ignored.

use std::path::Path;

fn pkgbuild() -> Option<String> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("PKGBUILD");
    match std::fs::read_to_string(path) {
        Ok(text) => Some(text),
        Err(_) => {
            eprintln!("skipped: hyprnux-store/PKGBUILD is only in the hyprnux-packages repository");
            None
        }
    }
}

/// The body of `package_<name>()`, up to its closing brace at the start of a
/// line.
fn package_fn<'a>(text: &'a str, name: &str) -> &'a str {
    let head = format!("\npackage_{name}() {{\n");
    let start = text.find(&head).expect("the package function") + head.len();
    let len = text[start..].find("\n}\n").expect("its end");
    &text[start..start + len]
}

/// The words of a bash array `name=( … )`, comments left out.
fn array(text: &str, name: &str) -> Vec<String> {
    let head = format!("\n{name}=(");
    let start = text.find(&head).expect("the array") + head.len();
    let len = text[start..].find(')').expect("its end");
    text[start..start + len]
        .lines()
        .map(|line| line.split('#').next().unwrap_or(""))
        .flat_map(str::split_whitespace)
        .map(str::to_owned)
        .collect()
}

/// The entries of a bash array `name=( … )` inside a package function's
/// `body`, one per line, quotes and comments left out.
fn entries(body: &str, name: &str) -> Vec<String> {
    let head = format!("\n    {name}=(\n");
    let start = body.find(&head).expect("the array") + head.len();
    let len = body[start..].find("\n    )\n").expect("its end");
    body[start..start + len]
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(|line| line.trim_matches(|c| c == '\'' || c == '"').to_owned())
        .collect()
}

/// The app pins the root helper at its own version and only suggests AUR
/// building; AUR building pins the helper itself.
#[test]
#[ignore = "reads package_hyprnux-store-aurbuild, which the PKGBUILD does not define"]
fn the_app_depends_on_the_helper_and_only_suggests_aur_building() {
    let Some(text) = pkgbuild() else {
        return;
    };
    let app = package_fn(&text, "hyprnux-store");
    let depends = entries(app, "depends");
    assert!(
        depends.contains(&"hyprnux-store-helper=$pkgver-$pkgrel".to_owned()),
        "{depends:?}"
    );
    assert!(
        depends
            .iter()
            .all(|entry| !entry.starts_with("hyprnux-store-aurbuild")),
        "{depends:?}"
    );
    let optdepends = entries(app, "optdepends");
    assert!(
        optdepends.contains(&"hyprnux-store-aurbuild: software from the AUR".to_owned()),
        "{optdepends:?}"
    );
    let aur = package_fn(&text, "hyprnux-store-aurbuild");
    assert!(entries(aur, "depends").contains(&"hyprnux-store-helper=$pkgver-$pkgrel".to_owned()));
    let helper = package_fn(&text, "hyprnux-store-helper");
    assert!(!helper.contains("hyprnux-store-aurbuild"));
}

#[test]
#[ignore = "reads package_hyprnux-store-aurbuild, which the PKGBUILD does not define"]
fn installing_aur_building_makes_the_build_account_and_nothing_else() {
    let Some(text) = pkgbuild() else {
        return;
    };
    let body = package_fn(&text, "hyprnux-store-aurbuild");
    for word in [
        "systemd/system",
        "systemd/user",
        "polkit-1",
        "tmpfiles.d",
        "libalpm/hooks",
        "udev",
        "dbus-1",
        "install=",
        "ln ",
    ] {
        assert!(
            !body.contains(word),
            "package_hyprnux-store-aurbuild names {word}"
        );
    }
    // Every program it installs goes through the one loop, into the
    // helper's folder, executable by root and nobody's to write; the one
    // other file is the account's, read by systemd-sysusers.
    let installs: Vec<&str> = body
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with("install "))
        .collect();
    assert_eq!(
        installs,
        [
            "install -dm755 \"$lib\"",
            "install -m755 \"$release/$entry\" \"$lib/$entry\"",
            "install -Dm644 data/sysusers/hyprnux-store-aurbuild.conf \\"
        ]
    );
    assert!(body.contains("\"$pkgdir/usr/lib/sysusers.d/hyprnux-store-aurbuild.conf\""));
    assert!(body.contains("local lib=\"$pkgdir/usr/lib/hyprnux-store\""));
    assert!(body.contains("for entry in \"${_aur_entry_points[@]}\" \"${_aur_programs[@]}\"; do"));
    // And those are the two entry points, the checker and the stage
    // program, nothing more.
    assert_eq!(
        array(&text, "_aur_entry_points"),
        [
            "hyprnux-store-helper-build",
            "hyprnux-store-helper-install-aur"
        ]
    );
    assert_eq!(
        array(&text, "_aur_programs"),
        [
            "hyprnux-store-aurbuild-check",
            "hyprnux-store-aurbuild-stage"
        ]
    );
}
