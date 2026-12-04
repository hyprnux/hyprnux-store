//! What the PKGBUILD ships: two packages, the app and the root helper. The
//! helper installs an AUR package the app built under the person's account
//! (`hyprnux-store-helper-install-aur`, its bytes on stdin); the programs of
//! AUR building in a build account (`hyprnux-store-helper-build`, the
//! checker and the stage program) are in the crate and not packaged.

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

/// The two packages, and the app pins the helper at its own version.
#[test]
fn the_app_and_its_helper_are_the_two_packages() {
    let Some(text) = pkgbuild() else {
        return;
    };
    assert_eq!(
        array(&text, "pkgname"),
        ["hyprnux-store", "hyprnux-store-helper"]
    );
    let app = package_fn(&text, "hyprnux-store");
    let depends = entries(app, "depends");
    assert!(
        depends.contains(&"hyprnux-store-helper=$pkgver-$pkgrel".to_owned()),
        "{depends:?}"
    );
    assert!(!text.contains("\npackage_hyprnux-store-aurbuild()"));
}

/// The helper ships install-aur with its other entry points, through the
/// one loop, and nothing of AUR building: no build entry point, no checker,
/// no stage program, no build account. Nor `maintain`, until its `unlock`
/// verb is written (`docs/privileged-helper.md` section 4).
#[test]
fn the_helper_ships_install_aur_and_nothing_of_aur_building() {
    let Some(text) = pkgbuild() else {
        return;
    };
    assert_eq!(
        array(&text, "_entry_points"),
        [
            "hyprnux-store-helper-update",
            "hyprnux-store-helper-install",
            "hyprnux-store-helper-remove",
            "hyprnux-store-helper-install-aur",
            "hyprnux-store-commit",
        ]
    );
    let helper = package_fn(&text, "hyprnux-store-helper");
    assert!(helper.contains("for entry in \"${_entry_points[@]}\"; do"));
    for word in [
        "helper-build",
        "aurbuild",
        "sysusers",
        "_aur_entry_points",
        "_aur_programs",
        "helper-maintain",
    ] {
        assert!(!text.contains(word), "the PKGBUILD names {word}");
    }
}

/// Nothing in the app's code names the AUR building package outside a
/// comment, and no catalog text names it: it is not shipped, so no plan,
/// request or text can point a person at it. Its programs
/// (`hyprnux-store-aurbuild-check`, `-stage`) are other names.
#[test]
fn the_app_never_names_aur_building_as_something_to_install() {
    let name = concat!("hyprnux-store-", "aurbuild");
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut found = Vec::new();
    let mut folders = vec![root.join("src")];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
                continue;
            }
            if path.extension().is_none_or(|ext| ext != "rs") {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            for (at, line) in text.lines().enumerate() {
                let code = line.split("//").next().unwrap_or("");
                let named = code
                    .match_indices(name)
                    .any(|(i, _)| !code[i + name.len()..].starts_with('-'));
                if named {
                    found.push(format!("{}:{}", path.display(), at + 1));
                }
            }
        }
    }
    assert_eq!(found, Vec::<String>::new());
    // The catalogs.
    for tag in ["en", "fr"] {
        let text = std::fs::read_to_string(root.join(format!("locales/{tag}.json"))).unwrap();
        let mut named = Vec::new();
        strings_naming(
            &serde_json::from_str(&text).unwrap(),
            name,
            String::new(),
            &mut named,
        );
        assert_eq!(named, Vec::<String>::new(), "{tag}");
    }
}

/// The keys under `prefix` of the strings of `value` that name `name`
/// (not one of its programs), in the catalog's order.
fn strings_naming(value: &serde_json::Value, name: &str, prefix: String, out: &mut Vec<String>) {
    match value {
        serde_json::Value::Object(map) => {
            for (key, value) in map {
                let path = if prefix.is_empty() {
                    key.clone()
                } else {
                    format!("{prefix}.{key}")
                };
                strings_naming(value, name, path, out);
            }
        }
        serde_json::Value::String(text)
            if text
                .match_indices(name)
                .any(|(i, _)| !text[i + name.len()..].starts_with('-')) =>
        {
            out.push(prefix);
        }
        _ => {}
    }
}

#[test]
fn no_package_has_a_scriptlet() {
    let Some(text) = pkgbuild() else {
        return;
    };
    for line in text.lines() {
        let line = line.trim_start();
        assert!(!line.starts_with("install="), "{line}");
    }
}

/// The sysusers file (AUR building's, not packaged) makes the two
/// accounts of AUR building and no other:
/// the checker's, `hyprnux-aurbuild`, and pasta's, `hyprnux-aurnet`, which
/// owns the user namespace of each build namespace. Each is a
/// system account (`u!`, an id systemd-sysusers picks, locked), no home,
/// no shell, its own group.
#[test]
fn the_sysusers_file_makes_the_checker_s_and_pasta_s_accounts() {
    let text = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("data/sysusers/hyprnux-store-aurbuild.conf"),
    )
    .unwrap();
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .collect();
    assert_eq!(
        lines,
        [
            "u! hyprnux-aurbuild - \"Hyprnux Store community builds\" /var/empty /usr/bin/nologin",
            "u! hyprnux-aurnet - \"Hyprnux Store community builds network\" /var/empty \
             /usr/bin/nologin",
        ]
    );
}

/// The app ships the Flathub remote file under its own folder, never under
/// flatpak's remotes.d (flatpak would load that one as a system remote), and
/// takes no hard dependency on flatpak (flatpak stays an optdepend).
#[test]
fn the_app_ships_the_flathub_file_outside_remotes_d_and_flatpak_is_optional() {
    let Some(text) = pkgbuild() else {
        return;
    };
    let app = package_fn(&text, "hyprnux-store");
    assert!(
        app.contains(
            "install -Dm644 data/flathub.flatpakrepo \
             \"$pkgdir/usr/share/hyprnux-store/flathub.flatpakrepo\""
        ),
        "the Flathub file is not installed under /usr/share/hyprnux-store"
    );
    assert!(
        !text.contains("remotes.d/flathub") && !text.contains("/etc/flatpak"),
        "the PKGBUILD must not put a remote where flatpak loads it by itself"
    );
    let depends = entries(app, "depends");
    assert!(
        depends.iter().all(|dep| !dep.starts_with("flatpak")),
        "flatpak must not be a depend: {depends:?}"
    );
    let optdepends = entries(app, "optdepends");
    assert!(
        optdepends.iter().any(|dep| dep.starts_with("flatpak:")),
        "{optdepends:?}"
    );
    // The helper (root code) takes no part in it.
    let helper = package_fn(&text, "hyprnux-store-helper");
    assert!(
        !helper.contains("flatpak"),
        "the root helper ships nothing of Flatpak"
    );
}

/// The shipped copy is the file the shared reader accepts: one group, the
/// one Flathub URL, a key, nothing that weakens the check, and the very
/// bytes approved (the copy of Arch's flatpak 1.18.4 file).
#[test]
fn the_vendored_flathub_file_has_one_group_the_flathub_url_and_a_key() {
    use sha2::{Digest, Sha256};
    const APPROVED_SHA256: &str =
        "3371dd250e61d9e1633630073fefda153cd4426f72f4afa0c3373ae2e8fea03a";
    let bytes =
        std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("data/flathub.flatpakrepo"))
            .unwrap();
    // The reader the store runs before every add accepts it as shipped.
    assert_eq!(hyprnux_flathub_file::check_contents(&bytes), Ok(()));
    let digest: String = Sha256::digest(&bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    assert_eq!(digest, APPROVED_SHA256, "the shipped Flathub file changed");
    let text = String::from_utf8(bytes).expect("the file is UTF-8 text");
    let groups: Vec<&str> = text.lines().filter(|l| l.starts_with('[')).collect();
    assert_eq!(groups, ["[Flatpak Repo]"]);
    assert!(text
        .lines()
        .any(|l| l == "Url=https://dl.flathub.org/repo/"));
    assert_eq!(text.lines().filter(|l| l.starts_with("Url=")).count(), 1);
    let key = text
        .lines()
        .find_map(|l| l.strip_prefix("GPGKey="))
        .unwrap_or("");
    assert!(key.len() > 1000, "GPGKey is missing or cut short");
    assert!(!text.contains("NoGpgVerify") && !text.contains("NoDeps"));
}
