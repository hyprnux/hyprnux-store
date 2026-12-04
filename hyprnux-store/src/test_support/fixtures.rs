//! Checks on the fixtures themselves: no fixture names this machine or its
//! user, and the catalog fixtures (`tests/fixtures/catalog/`) are what their
//! `PROVENANCE.md` lists, in the shapes the catalog's readers will meet.

use std::fs;
use std::io::Read;
use std::path::Path;

use flate2::read::MultiGzDecoder;

use super::{catalog_root, fixtures_dir, runtime_fixture, Scratch};
use crate::backend::pacman::dbcopy::RuntimeDbCopy;
use crate::backend::pacman::syncdb::{LocalIndex, SyncIndex};
use crate::ident::{AppId, PackageName, RepoPkg};

/// Every file under `dir`, as paths relative to it, sorted.
fn files_under(dir: &Path) -> Vec<String> {
    fn walk(dir: &Path, base: &Path, found: &mut Vec<String>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path, base, found);
            } else {
                let relative = path.strip_prefix(base).unwrap();
                found.push(relative.to_string_lossy().into_owned());
            }
        }
    }
    let mut found = Vec::new();
    walk(dir, dir, &mut found);
    found.sort();
    found
}

/// `bytes`, gunzipped when they are gzip (capped well above any fixture).
fn gunzipped(bytes: &[u8]) -> Option<Vec<u8>> {
    if !bytes.starts_with(&[0x1f, 0x8b]) {
        return None;
    }
    let mut out = Vec::new();
    MultiGzDecoder::new(bytes)
        .take(16 << 20)
        .read_to_end(&mut out)
        .unwrap();
    Some(out)
}

/// The text of a catalog file of the fixture system.
fn catalog_xml(repo: &str) -> String {
    let path = catalog_root()
        .swcatalog_xml_dir()
        .join(format!("{repo}.xml.gz"));
    String::from_utf8(gunzipped(&fs::read(path).unwrap()).unwrap()).unwrap()
}

/// The lines of the component `id` in `xml`, its opening line first.
fn component<'a>(xml: &'a str, id: &str) -> Vec<&'a str> {
    let wanted = format!("  <id>{id}</id>");
    let mut current: Vec<&str> = Vec::new();
    for line in xml.lines() {
        if line.starts_with("<component ") {
            current = vec![line];
        } else if !current.is_empty() {
            current.push(line);
            if line.starts_with("</component>") {
                if current.contains(&wanted.as_str()) {
                    return current;
                }
                current.clear();
            }
        }
    }
    panic!("no component {id}");
}

/// User and host names too common to tell one machine: the fixtures hold
/// them as plain words (`desktop` in a category, `user` in a description),
/// so a VM, a container or a package build whose user or host is named so
/// would fail the check for nothing. The first eleven are the usual
/// defaults; the rest are such words the fixtures hold today. Compared in
/// any case. The home path and the machine id are never skipped this way.
const GENERIC_NAMES: &[&str] = &[
    "user",
    "desktop",
    "home",
    "localhost",
    "archlinux",
    "arch",
    "linux",
    "root",
    "test",
    "builder",
    "build",
    "tests",
    "dev",
    "developer",
    "server",
    "computer",
    "machine",
    "host",
    "local",
    "default",
    "container",
    "git",
    "http",
    "nobody",
];

/// The values that would name this machine or its user, read now: the
/// user name, the home folder and its last part, the host name and the
/// machine id.
///
/// This test reads `/etc` and the environment on purpose: it is the one
/// check of the fixtures against the machine the tests run on.
fn personal_values() -> Vec<String> {
    let mut names = Vec::new();
    let mut exact = Vec::new();
    for var in ["USER", "LOGNAME"] {
        names.extend(std::env::var(var).ok());
    }
    if let Ok(home) = std::env::var("HOME") {
        let home = home.trim_end_matches('/').to_string();
        names.extend(home.rsplit('/').next().map(str::to_string));
        // `/root` or `/build` alone names no one; a folder under `home` does.
        if home.matches('/').count() >= 2 {
            exact.push(home);
        }
    }
    let read = |file: &str| {
        fs::read_to_string(file)
            .ok()
            .map(|text| text.trim().to_string())
    };
    names.extend(read("/etc/hostname"));
    exact.extend(read("/etc/machine-id"));
    kept_values(names, exact)
}

/// What the check looks for: each of `names` unless shorter than 3 bytes
/// (it would match any text) or in [`GENERIC_NAMES`], and each of `exact`
/// unless empty.
fn kept_values(names: Vec<String>, exact: Vec<String>) -> Vec<String> {
    let generic = |name: &str| GENERIC_NAMES.iter().any(|g| g.eq_ignore_ascii_case(name));
    let mut values: Vec<String> = names
        .into_iter()
        .filter(|name| name.len() >= 3 && !generic(name))
        .chain(exact.into_iter().filter(|value| !value.is_empty()))
        .collect();
    values.sort();
    values.dedup();
    values
}

/// The runs of `[A-Za-z0-9._-]` in `bytes` (the characters of a user or
/// host name, so a host named `arch` is not found in `archlinux`), without
/// the punctuation that ends a sentence or a list.
fn tokens(bytes: &[u8]) -> impl Iterator<Item = &[u8]> {
    fn edge(byte: &u8) -> bool {
        matches!(byte, b'.' | b'_' | b'-')
    }
    bytes
        .split(|byte| !(byte.is_ascii_alphanumeric() || edge(byte)))
        .map(|token| {
            let start = token.iter().position(|b| !edge(b)).unwrap_or(token.len());
            let end = token
                .iter()
                .rposition(|b| !edge(b))
                .map_or(start, |i| i + 1);
            &token[start..end]
        })
        .filter(|token| !token.is_empty())
}

/// Whether `text` holds `value`: as a whole token, or anywhere for a path.
fn names(text: &[u8], value: &str) -> bool {
    if value.contains('/') {
        text.windows(value.len())
            .any(|window| window == value.as_bytes())
    } else {
        tokens(text).any(|token| token == value.as_bytes())
    }
}

#[test]
fn no_fixture_names_this_machine_or_its_user() {
    let values = personal_values();
    let top = fixtures_dir();
    for file in files_under(&top) {
        let bytes = fs::read(top.join(&file)).unwrap();
        let unpacked = gunzipped(&bytes);
        for value in &values {
            let found = names(file.as_bytes(), value)
                || names(&bytes, value)
                || unpacked.as_deref().is_some_and(|text| names(text, value));
            assert!(
                !found,
                "tests/fixtures/{file} names this machine or its user; fixtures hold public data only"
            );
        }
    }
}

/// What the recorded guarded runs (`tests/fixtures/pacman/questions/guarded/`)
/// must not hold: the recording VM's name and address range, the recording
/// user's folders (under `home`) and root folders, the VM's machine id and its ssh host key (throwaway
/// values of a VM that is gone, so listed here as they are). The machine the
/// tests run on is checked beside them by [`personal_values`].
const GUARDED_FORBIDDEN: &[&str] = &[
    "recorder-vm",
    "10.0.2.",
    "/home/",
    "arch@",
    "/root/",
    // The VM's /etc/machine-id.
    "64286dd994764e2a9e944bd9501f3b6a",
    // Its ssh host key: the SHA256 and MD5 fingerprints, and the key.
    "5QVLirXbcQN89/92L5HM7IjXxxDc2fmmthuUaC4licY",
    "c5:9d:06:a4:fb:ad:0c:0b:f5:db:06:17:99:4b:b8:f1",
    "AAAAC3NzaC1lZDI1NTE5AAAAIArSoULUV1hThoNGOns3bvwenurm0e1uaI6wsZltfRWg",
];

/// The forbidden strings of [`GUARDED_FORBIDDEN`] that `bytes` holds.
fn guarded_leaks(bytes: &[u8]) -> Vec<&'static str> {
    GUARDED_FORBIDDEN
        .iter()
        .copied()
        .filter(|forbidden| {
            bytes
                .windows(forbidden.len())
                .any(|window| window == forbidden.as_bytes())
        })
        .collect()
}

#[test]
fn the_recorded_guarded_runs_name_no_vm_user_or_host() {
    // The scan is not empty: it finds each string where it is.
    for forbidden in GUARDED_FORBIDDEN {
        let text = format!("before {forbidden} after");
        assert_eq!(guarded_leaks(text.as_bytes()), [*forbidden]);
    }
    assert_eq!(guarded_leaks(b"extra/tree 2.3.2-1 0"), [] as [&str; 0]);

    let top = fixtures_dir().join("pacman/questions/guarded");
    let files = files_under(&top);
    assert!(files.len() > 100, "{} files", files.len());
    let personal = personal_values();
    for file in files {
        let bytes = fs::read(top.join(&file)).unwrap();
        assert_eq!(
            guarded_leaks(file.as_bytes()),
            [] as [&str; 0],
            "the name of guarded/{file}"
        );
        assert_eq!(
            guarded_leaks(&bytes),
            [] as [&str; 0],
            "guarded/{file} holds a private detail of the recording VM"
        );
        for value in &personal {
            assert!(
                !names(&bytes, value),
                "guarded/{file} names this machine or its user"
            );
        }
    }
}

#[test]
fn the_privacy_check_finds_a_name_as_a_token_and_a_path_anywhere() {
    assert!(names(b"jdoe@laptop:~$", "laptop"));
    assert!(names(b"by jdoe.", "jdoe"));
    assert!(!names(b"archlinux-arch-extra", "arch"));
    assert!(!names(b"jdoe2", "jdoe"));
    assert!(names(b"cd /home/jdoe/src", "/home/jdoe"));
    let packed = super::db::gzip(b"cd /home/jdoe/x");
    assert!(names(&gunzipped(&packed).unwrap(), "/home/jdoe"));
    assert_eq!(gunzipped(b"plain"), None);

    // A generic user or host name is skipped, a path or an id never is.
    let owned = |items: &[&str]| items.iter().map(|item| item.to_string()).collect();
    assert_eq!(
        kept_values(
            owned(&["user", "Desktop", "jdoe", "jd", ""]),
            owned(&["/home/user", "0123abcd", ""])
        ),
        ["/home/user", "0123abcd", "jdoe"]
    );
}

/// The catalog fixture folder holds what `PROVENANCE.md` lists, and nothing
/// else, under 200 KB.
#[test]
fn the_catalog_fixture_folder_is_what_its_provenance_lists() {
    let top = fixtures_dir().join("catalog");
    let found = files_under(&top);
    assert_eq!(
        found,
        [
            "PROVENANCE.md",
            "appstream/extra-kinds.xml.gz",
            "appstream/search-corpus.xml.gz",
            "classify/cases.json",
            "handmade/hostile/bad-lang.xml",
            "handmade/hostile/deep.xml",
            "handmade/hostile/doctype.xml",
            "handmade/hostile/latin-1.xml",
            "handmade/hostile/long-field.xml",
            "handmade/hostile/no-id.xml",
            "handmade/hostile/truncated.xml",
            "handmade/tricky.xml",
            "root/usr/share/swcatalog/xml/core.xml.gz",
            "root/usr/share/swcatalog/xml/extra.xml.gz",
            "root/usr/share/swcatalog/xml/multilib.xml.gz",
            "root/var/lib/pacman/local/ALPM_DB_VERSION",
            "root/var/lib/pacman/local/cantarell-fonts-1:0.311-1/desc",
            "root/var/lib/pacman/local/cantarell-fonts-1:0.311-1/files",
            "root/var/lib/pacman/local/firefox-156.0.1-1/desc",
            "root/var/lib/pacman/local/firefox-156.0.1-1/files",
            "root/var/lib/pacman/local/zlib-1:1.3.2-3/desc",
            "root/var/lib/pacman/local/zlib-1:1.3.2-3/files",
            "root/var/lib/pacman/sync/core.db",
            "root/var/lib/pacman/sync/extra.db",
            "root/var/lib/pacman/sync/multilib.db",
            "search/packages.json",
            "search/queries.json",
        ]
    );
    let provenance = fs::read_to_string(top.join("PROVENANCE.md")).unwrap();
    for file in &found[1..] {
        let named = file.rsplit('/').nth(1).filter(|part| part.contains('-'));
        let named = named.unwrap_or_else(|| file.rsplit('/').next().unwrap());
        assert!(
            provenance.contains(named),
            "{named} is not in PROVENANCE.md"
        );
    }
    let total: u64 = found
        .iter()
        .map(|file| fs::metadata(top.join(file)).unwrap().len())
        .sum();
    assert!(
        total < 200_000,
        "the catalog fixtures stay small: {total} bytes"
    );
}

/// The synthesized installed packages and the rebuilt sync databases read
/// through the store's own readers, folder names and all.
#[test]
fn the_catalog_fixture_system_reads_through_the_pacman_readers() {
    let root = catalog_root();
    let local = LocalIndex::read(&root).unwrap();
    assert_eq!(local.len(), 3);
    assert_eq!(local.skipped(), Default::default());
    for (name, version) in [
        ("firefox", "156.0.1-1"),
        ("zlib", "1:1.3.2-3"),
        ("cantarell-fonts", "1:0.311-1"),
    ] {
        let record = local.get(&name.parse::<PackageName>().unwrap()).unwrap();
        assert_eq!(record.version.as_str(), version, "{name}");
    }

    let scratch = Scratch::new("catalog-fixture");
    let copy = RuntimeDbCopy::prepare(&runtime_fixture(&scratch), &root).unwrap();
    let sync = SyncIndex::read(&copy).unwrap();
    assert_eq!(sync.len(), 9);
    assert_eq!(sync.skipped(), Default::default());
    for pkg in [
        "core/zlib",
        "extra/firefox",
        "extra/vlc",
        "extra/gimp",
        "extra/cantarell-fonts",
        "extra/blobby2",
        "extra/plan9port",
        "extra/archlinux-appstream-data",
        "multilib/steam",
    ] {
        assert!(
            sync.get(&pkg.parse::<RepoPkg>().unwrap()).is_some(),
            "{pkg}"
        );
    }
}

/// Synthesized entries carry the fixed date, and only installed packages
/// have a `files` list.
#[test]
fn the_installed_packages_are_synthesized_with_fixed_dates() {
    let local = catalog_root().pacman_local_dir();
    for (folder, dependency) in [
        ("firefox-156.0.1-1", false),
        ("zlib-1:1.3.2-3", true),
        ("cantarell-fonts-1:0.311-1", true),
    ] {
        let desc = fs::read_to_string(local.join(folder).join("desc")).unwrap();
        assert!(desc.contains("%INSTALLDATE%\n1790000000\n"), "{folder}");
        assert_eq!(desc.contains("%REASON%\n1\n"), dependency, "{folder}");
        let files = fs::read_to_string(local.join(folder).join("files")).unwrap();
        assert!(files.starts_with("%FILES%\nusr/\n"), "{folder}");
    }
}

/// The real AppStream extract holds the cases the catalog must handle.
#[test]
fn the_appstream_extract_holds_the_real_tricky_cases() {
    let extra = catalog_xml("extra");

    // GIMP's first name is a translation, and it provides an older id.
    let gimp = component(&extra, "org.gimp.GIMP");
    let first_name = gimp.iter().find(|line| line.contains("<name")).unwrap();
    assert!(first_name.contains(r#"xml:lang="ar""#), "{first_name}");
    assert!(gimp.contains(&"    <id>gimp.desktop</id>"));
    assert!(gimp.iter().any(|line| line.trim() == "<ul>"));

    // Legacy ids: no domain at all (refused), a desktop-file id (kept).
    assert!(component(&extra, "blobby").len() > 2);
    assert!("blobby".parse::<AppId>().is_err());
    let acme = component(&extra, "acme.desktop");
    assert!("acme.desktop".parse::<AppId>().is_ok());
    assert!(!acme.iter().any(|line| line.contains("xml:lang")));

    // Firefox's screenshots: a source image each, no thumbnail anywhere.
    let firefox = component(&extra, "org.mozilla.firefox");
    let sources = firefox
        .iter()
        .filter(|line| line.contains(r#"<image type="source""#));
    assert_eq!(sources.count(), 3);
    assert!(!extra.contains(r#"type="thumbnail""#));

    // A font component, and only the kept translations.
    assert!(component(&extra, "org.gnome.cantarell")[0].contains(r#"type="font""#));
    for lang in extra.split(r#"xml:lang=""#).skip(1) {
        let lang = lang.split('"').next().unwrap();
        assert!(["ar", "de", "fr", "pt-BR"].contains(&lang), "{lang}");
    }

    let multilib = catalog_xml("multilib");
    assert!(component(&multilib, "com.valvesoftware.Steam.desktop").len() > 2);
    assert!(!catalog_xml("core").contains("<component "));
}

/// The hand-made cases are all there, each marked as hand-made, with ids
/// no real app has.
#[test]
fn the_hand_made_cases_are_marked_and_complete() {
    let path = fixtures_dir().join("catalog/handmade/tricky.xml");
    let text = fs::read_to_string(path).unwrap();
    for case in [
        "legacy id",
        "description with markup",
        "missing locale",
        "screenshot without a thumbnail",
    ] {
        assert!(
            text.contains(&format!("HAND-MADE case \"{case}\"")),
            "{case}"
        );
    }
    let ids: Vec<&str> = text
        .lines()
        .filter_map(|line| line.strip_prefix("  <id>")?.strip_suffix("</id>"))
        .collect();
    assert_eq!(ids.len(), 6);
    for id in &ids {
        assert!(
            id.starts_with("org.hyprnux.fixture.") || id.starts_with("hyprnux-fixture-"),
            "{id}"
        );
    }
    let (valid, skipped) = AppId::parse_each(&ids);
    assert_eq!(skipped, 1, "only the legacy id without a domain is refused");
    assert_eq!(valid.len(), 5);
    assert!(text.contains(r#"<summary xml:lang="fr">"#) && !text.contains("<summary>Seulement"));
    assert!(text.contains("<em>") && text.contains("<code>") && text.contains("<ol>"));
    assert!(text.contains(r#"<image type="thumbnail""#));
}

/// The hostile AppStream cases are each marked as hand-made, with ids and
/// packages no real app has.
#[test]
fn the_hostile_cases_are_marked() {
    let dir = fixtures_dir().join("catalog/handmade/hostile");
    let found = files_under(&dir);
    assert_eq!(found.len(), 7);
    for file in &found {
        // Read as bytes: one of them is Latin-1 on purpose.
        let bytes = fs::read(dir.join(file)).unwrap();
        let text = String::from_utf8_lossy(&bytes);
        assert!(text.contains("HAND-MADE case \""), "{file}");
        for line in text.lines() {
            for tag in ["<id>", "<pkgname>"] {
                if let Some(value) = line.trim().strip_prefix(tag) {
                    let value = value.split('<').next().unwrap().trim();
                    assert!(
                        value.is_empty()
                            || value.starts_with("org.hyprnux.fixture.")
                            || value.starts_with("hyprnux-fixture-"),
                        "{file}: {value}"
                    );
                }
            }
        }
    }
}
