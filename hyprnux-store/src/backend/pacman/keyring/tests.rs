use std::fs;
use std::os::fd::OwnedFd;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};

use super::*;
use crate::backend::pacman::syncdb::read_helper_package_in;
use crate::backend::SystemRoot;
use crate::i18n::french_typography;
use crate::i18n::{keys, I18n};
use crate::test_support::keyring::{
    eligible, id, key_import, package_bytes, package_tar, package_with, pgpsig, pkginfo_text,
    planned, sha256_hex, transcript, zstd, Entry, Machine, FILE, INSTALLED, OFFERED,
};
use crate::test_support::Scratch;

const KEY_ID: &str = "C06086337C50773E";
const UID: &str = "Jelle van der Waa <jelle@archlinux.org>";

fn the_key() -> MissingKey {
    MissingKey {
        key_id: ShownText::new(KEY_ID),
        uid: Some(ShownText::new(UID)),
    }
}

impl Machine {
    fn reason(&self) -> FallbackReason {
        match self.plan() {
            Ok(plan) => panic!("planned: {plan:?}"),
            Err(fallback) => {
                assert_eq!(fallback.key, the_key());
                fallback.reason
            }
        }
    }
}

fn name(text: &str) -> PackageName {
    text.parse().unwrap()
}

// --- Constants -----------------------------------------------------------

#[test]
fn the_keyring_is_pinned_to_core() {
    assert_eq!(
        ARCH_KEYRING.repo_pkg().to_string(),
        "core/archlinux-keyring"
    );
    assert_eq!(ARCH_KEYRING.repo_pkg().name().as_str(), ARCH_KEYRING.name);
}

// --- Eligibility and the one attempt -------------------------------------

#[test]
fn only_a_key_import_in_the_helpers_own_transcript_is_eligible() {
    let eligible = eligible();
    assert_eq!(eligible.key, the_key());
    assert_eq!(eligible.id, id());
    // A run with no key question needs nothing, and leaves the attempt.
    let mut step = KeyringStep::new(id());
    let (stdout, stderr, exit) = transcript("clean-ask64");
    assert!(matches!(
        step.after_download(&stdout, &stderr, exit),
        KeyringDecision::NotNeeded(DownloadOutcome::Clear { .. })
    ));
    let (stdout, stderr, exit) = key_import();
    assert!(matches!(
        step.after_download(&stdout, &stderr, exit),
        KeyringDecision::Eligible(_)
    ));
    // Another refusal is not a key import.
    let conflict = b":: a and b are in conflict. Remove b? [y/N] \n";
    assert!(matches!(
        KeyringStep::new(id()).after_download(conflict, b"", Exit::Code(1)),
        KeyringDecision::NotNeeded(DownloadOutcome::Refused(_))
    ));
}

#[test]
fn the_pre_step_is_tried_once_per_transaction() {
    let mut step = KeyringStep::new(id());
    let (stdout, stderr, exit) = key_import();
    assert!(matches!(
        step.after_download(&stdout, &stderr, exit),
        KeyringDecision::Eligible(_)
    ));
    for _ in 0..2 {
        match step.after_download(&stdout, &stderr, exit) {
            KeyringDecision::Fallback(fallback) => assert_eq!(
                fallback,
                Fallback {
                    reason: FallbackReason::AlreadyTried,
                    key: the_key(),
                }
            ),
            other => panic!("{other:?}"),
        }
    }
}

// --- The plan ------------------------------------------------------------

#[test]
fn a_newer_signed_keyring_in_core_is_planned() {
    let plan = Machine::offering(Entry::keyring()).plan().unwrap();
    assert_eq!(plan.file.as_str(), FILE);
    assert_eq!(plan.offered.as_str(), OFFERED);
    assert_eq!(plan.installed.as_str(), INSTALLED);
    assert_eq!(plan.sha256, sha256_hex(&package_bytes()).parse().unwrap());
    assert_eq!(plan.signature, pgpsig().parse().unwrap());
    assert_eq!(plan.key, the_key());
    assert_eq!(
        plan.download_step(),
        KeyringUpdate::new(&id()).download_step()
    );
    assert_eq!(
        plan.install_step(),
        KeyringUpdate::new(&id()).install_step(&FILE.parse().unwrap())
    );
    assert_eq!(
        plan.cache_dir().as_os_str(),
        "/run/hyprnux-store/00112233445566778899aabbccddeeff/cache"
    );
}

/// The helper's entry point reads `core.db` by the descriptor of its
/// `db/sync/`, held to the owner, and nothing else.
#[test]
fn the_entry_point_reads_by_the_helpers_descriptor() {
    let machine = Machine::offering(Entry::keyring());
    let local = || LocalIndex::read_with_details(&machine.root);
    let sync = open_dir(&machine.scratch.path().join("helper/sync"));
    assert_eq!(plan(eligible(), sync.as_fd(), me(), local()), Ok(planned()));
    // Another owner's database is not read.
    assert_eq!(
        plan(eligible(), sync.as_fd(), me() + 1, local())
            .unwrap_err()
            .reason,
        FallbackReason::HelperDbUnreadable
    );
    // No `core.db` in the folder: unreadable, never another database.
    let empty = Scratch::new("keyring-empty");
    let none = open_dir(empty.path());
    assert_eq!(
        plan(eligible(), none.as_fd(), me(), local())
            .unwrap_err()
            .reason,
        FallbackReason::HelperDbUnreadable
    );
}

#[test]
fn an_unreadable_database_falls_back() {
    let machine = Machine::offering(Entry::keyring());
    let sync = machine.scratch.path().join("helper/sync");
    let local = || LocalIndex::read_with_details(&machine.root);
    let missing = read_helper_package_in(&sync.join("nowhere"), &ARCH_KEYRING.repo_pkg());
    assert_eq!(
        plan_from(eligible(), missing, local()).unwrap_err().reason,
        FallbackReason::HelperDbUnreadable
    );
    let found = || read_helper_package_in(&sync, &ARCH_KEYRING.repo_pkg());
    let no_local = LocalIndex::read_with_details(&SystemRoot::sandbox(sync.join("x")).unwrap());
    assert_eq!(
        plan_from(eligible(), found(), no_local).unwrap_err().reason,
        FallbackReason::LocalDbUnreadable
    );
}

#[test]
fn the_keyring_must_be_in_core() {
    // Only in `extra`: not the official package.
    let machine = Machine::new(
        &[Entry::package("pacman", "7.1.0-2")],
        &[Entry::keyring()],
        &[Entry::package(ARCH_KEYRING.name, INSTALLED)],
    );
    assert_eq!(machine.reason(), FallbackReason::NotInRepo);
    // An entry under another name never stands in for it.
    let other = PackageDetails {
        name: name("other-keyring"),
        ..read_helper_package_in(
            &Machine::offering(Entry::keyring())
                .scratch
                .path()
                .join("helper/sync"),
            &ARCH_KEYRING.repo_pkg(),
        )
        .unwrap()
        .unwrap()
    };
    let machine = Machine::offering(Entry::keyring());
    assert_eq!(
        plan_from(
            eligible(),
            Ok(Some(other)),
            LocalIndex::read_with_details(&machine.root)
        )
        .unwrap_err()
        .reason,
        FallbackReason::NotInRepo
    );
}

#[test]
fn an_entry_with_an_unreadable_item_falls_back() {
    let entry = Entry::keyring().with(|e| e.depends.push("pacman>=".to_string()));
    assert_eq!(
        Machine::offering(entry).reason(),
        FallbackReason::UnreadableEntry
    );
}

#[test]
fn the_file_name_must_be_a_package_file_of_this_version() {
    for bad in [
        None,
        Some("../archlinux-keyring-20260909-1-any.pkg.tar.zst"),
        Some("sub/archlinux-keyring-20260909-1-any.pkg.tar.zst"),
        Some("-archlinux-keyring-20260909-1-any.pkg.tar.zst"),
        Some(".archlinux-keyring-20260909-1-any.pkg.tar.zst"),
        Some("archlinux-keyring-20260909-1-any.pkg.tar.gz"),
        Some("archlinux-keyring-20260909-1-any.pkg.tar.zst.sig"),
        // A valid package file, but only zstd is read for `.PKGINFO`.
        Some("archlinux-keyring-20260909-1-any.pkg.tar.xz"),
        // Another version, or another package, than the entry says.
        Some("archlinux-keyring-20250101-1-any.pkg.tar.zst"),
        Some("archlinux-keyring-20260909-10-any.pkg.tar.zst"),
        Some("glibc-20260909-1-any.pkg.tar.zst"),
    ] {
        let entry = Entry::keyring().with(|e| e.filename = bad.map(str::to_string));
        assert_eq!(
            Machine::offering(entry).reason(),
            FallbackReason::BadFileName,
            "{bad:?}"
        );
    }
    let arch = Entry::keyring()
        .with(|e| e.filename = Some("archlinux-keyring-20260909-1-x86_64.pkg.tar.zst".to_string()));
    assert!(Machine::offering(arch).plan().is_ok());
}

#[test]
fn the_signature_must_be_present_and_readable() {
    let without = Entry::keyring().with(|e| e.pgpsig = None);
    assert_eq!(
        Machine::offering(without).reason(),
        FallbackReason::NoSignature
    );
    for bad in [
        "not base64!",
        "iHUEAA", // unpadded
        "AAAA",   // no packet tag
        &base64::engine::general_purpose::STANDARD.encode(b"plain text"),
    ] {
        let entry = Entry::keyring().with(|e| e.pgpsig = Some(bad.to_string()));
        assert_eq!(
            Machine::offering(entry).reason(),
            FallbackReason::BadSignature,
            "{bad}"
        );
    }
}

#[test]
fn a_signature_is_bounded_base64_with_a_packet_tag() {
    let tagged = |len: usize| {
        let mut bytes = vec![0x89u8];
        bytes.resize(len, 7);
        base64::engine::general_purpose::STANDARD.encode(bytes)
    };
    // The largest whole base64 text within the bound, and one block more.
    let fits = MAX_PGPSIG_BYTES / 4 * 3;
    assert_eq!(tagged(fits).len(), MAX_PGPSIG_BYTES);
    assert!(tagged(fits).parse::<PgpSignature>().is_ok());
    assert!(tagged(fits + 1).parse::<PgpSignature>().is_err());
    assert!("".parse::<PgpSignature>().is_err());
    assert_eq!(pgpsig().parse::<PgpSignature>().unwrap().0[0], 0x88);
}

#[test]
fn the_checksum_must_be_64_lowercase_hex_digits() {
    let without = Entry::keyring().with(|e| e.sha256 = None);
    assert_eq!(
        Machine::offering(without).reason(),
        FallbackReason::NoChecksum
    );
    let good = sha256_hex(&package_bytes());
    for bad in [
        good.to_uppercase(),
        good[1..].to_string(),
        format!("{good}0"),
        format!("{}g", &good[1..]),
        String::new(),
    ] {
        assert!(bad.parse::<Sha256Hex>().is_err(), "{bad}");
        if bad.is_empty() {
            continue;
        }
        let entry = Entry::keyring().with(|e| e.sha256 = Some(bad.clone()));
        assert_eq!(
            Machine::offering(entry).reason(),
            FallbackReason::BadChecksum,
            "{bad}"
        );
    }
    let parsed: Sha256Hex = good.parse().unwrap();
    assert_eq!(
        parsed.as_bytes().as_slice(),
        Sha256::digest(package_bytes()).as_slice()
    );
}

#[test]
fn the_keyring_must_already_be_installed() {
    let machine = Machine::new(
        &[Entry::keyring()],
        &[],
        &[Entry::package("pacman", "7.1.0-1")],
    );
    assert_eq!(machine.reason(), FallbackReason::NotInstalled);
}

#[test]
fn the_offered_keyring_must_be_newer_than_the_installed_one() {
    for installed in [OFFERED, "20260909-2", "20261001-1", "1:20200101-1"] {
        let machine = Machine::new(
            &[Entry::keyring()],
            &[],
            &[
                Entry::package(ARCH_KEYRING.name, installed),
                Entry::package("pacman", "7.1.0-1"),
            ],
        );
        assert_eq!(
            machine.reason(),
            FallbackReason::NotNewer {
                offered: ShownText::new(OFFERED),
                installed: ShownText::new(installed),
            },
            "{installed}"
        );
    }
    // A release newer than the installed one is an update.
    let machine = Machine::new(
        &[Entry::keyring()],
        &[],
        &[
            Entry::package(ARCH_KEYRING.name, "20260909-0.1"),
            Entry::package("pacman", "7.1.0-1"),
        ],
    );
    assert!(machine.plan().is_ok());
}

#[test]
fn every_dependency_must_be_met_by_the_installed_packages() {
    for (depends, met) in [
        ("pacman", true),
        ("pacman>=7.1", true),
        ("pacman=7.1.0-1", true),
        // Upgraded in `core`, not installed: the local database decides.
        ("pacman>=7.1.0-2", false),
        ("pacman<7", false),
        ("gnupg", false),
        ("pacman: the package manager", true),
    ] {
        let entry = Entry::keyring().with(|e| e.depends = vec![depends.to_string()]);
        let machine = Machine::offering(entry);
        if met {
            assert!(machine.plan().is_ok(), "{depends}");
        } else {
            assert_eq!(
                machine.reason(),
                FallbackReason::UnmetDependency(Depend::parse(depends).unwrap()),
                "{depends}"
            );
        }
    }
    // By a provision, versioned as libalpm wants it.
    let provider = Entry::package("pacman-git", "7.2.r1-1").with(|e| {
        e.provides = vec!["pacman-api=7.2".to_string()];
    });
    for (depends, met) in [("pacman-api>=7", true), ("pacman-api>7.2", false)] {
        let entry = Entry::keyring().with(|e| e.depends = vec![depends.to_string()]);
        let machine = Machine::with_installed(entry, vec![provider.clone()]);
        assert_eq!(machine.plan().is_ok(), met, "{depends}");
    }
}

#[test]
fn no_conflict_may_touch_an_installed_package() {
    let installed = vec![
        Entry::package("old-keys", "1-1"),
        Entry::package("keys-ng", "2-1").with(|e| e.provides = vec!["keys".to_string()]),
    ];
    for (conflict, hit) in [
        ("old-keys", "old-keys"),
        // Any version: wider than pacman, on purpose.
        ("old-keys>5", "old-keys"),
        ("keys", "keys-ng"),
    ] {
        let entry = Entry::keyring().with(|e| e.conflicts = vec![conflict.to_string()]);
        assert_eq!(
            Machine::with_installed(entry, installed.clone()).reason(),
            FallbackReason::Conflict(name(hit)),
            "{conflict}"
        );
    }
    let entry = Entry::keyring().with(|e| e.conflicts = vec!["absent".to_string()]);
    assert!(Machine::with_installed(entry, installed).plan().is_ok());
}

#[test]
fn no_installed_package_may_conflict_with_it() {
    for (conflict, provides) in [
        ("archlinux-keyring", vec![]),
        ("archlinux-keyring<30000000", vec![]),
        ("keyring-api", vec!["keyring-api=2".to_string()]),
    ] {
        let blocker =
            Entry::package("blocker", "1-1").with(|e| e.conflicts = vec![conflict.to_string()]);
        let entry = Entry::keyring().with(|e| e.provides = provides.clone());
        assert_eq!(
            Machine::with_installed(entry, vec![blocker]).reason(),
            FallbackReason::Conflict(name("blocker")),
            "{conflict}"
        );
    }
    // The installed keyring's own conflicts leave with it.
    let machine = Machine::new(
        &[Entry::keyring()],
        &[],
        &[
            Entry::package(ARCH_KEYRING.name, INSTALLED)
                .with(|e| e.conflicts = vec!["archlinux-keyring".to_string()]),
            Entry::package("pacman", "7.1.0-1"),
        ],
    );
    assert!(machine.plan().is_ok());
}

#[test]
fn it_may_replace_no_installed_package() {
    let installed = vec![
        Entry::package("old-keys", "1-1"),
        Entry::package("keys-ng", "2-1").with(|e| e.provides = vec!["keys".to_string()]),
    ];
    for (replaces, hit) in [("old-keys", "old-keys"), ("keys", "keys-ng")] {
        let entry = Entry::keyring().with(|e| e.replaces = vec![replaces.to_string()]);
        assert_eq!(
            Machine::with_installed(entry, installed.clone()).reason(),
            FallbackReason::Replaces(name(hit)),
            "{replaces}"
        );
    }
    let entry = Entry::keyring().with(|e| e.replaces = vec!["absent".to_string()]);
    assert!(Machine::with_installed(entry, installed).plan().is_ok());
}

// --- The downloaded file -------------------------------------------------

fn me() -> u32 {
    rustix::process::geteuid().as_raw()
}

/// A cache folder with the keyring file in it, and its opened handle.
fn cache(bytes: &[u8]) -> (Scratch, PathBuf, OwnedFd) {
    let scratch = Scratch::new("keyring-cache");
    let dir = scratch.path().join("cache");
    fs::create_dir_all(&dir).unwrap();
    let file = dir.join(FILE);
    fs::write(&file, bytes).unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
    let fd = open_dir(&dir);
    (scratch, dir, fd)
}

fn open_dir(dir: &Path) -> OwnedFd {
    rustix::fs::open(
        dir,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .unwrap()
}

fn file_problem(result: Result<(), Fallback>) -> FileProblem {
    match result.unwrap_err() {
        Fallback {
            reason: FallbackReason::File(problem),
            key,
        } => {
            assert_eq!(key, the_key());
            problem
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn the_downloaded_file_passes_when_it_is_the_entrys() {
    let (_scratch, _dir, fd) = cache(&package_bytes());
    assert_eq!(planned().check_file_owned_by(&fd, me()), Ok(()));
}

#[test]
fn the_downloaded_file_must_match_its_checksum() {
    let (_scratch, _dir, fd) = cache(b"other bytes");
    assert_eq!(
        file_problem(planned().check_file_owned_by(&fd, me())),
        FileProblem::ChecksumMismatch
    );
}

#[test]
fn the_downloaded_file_must_be_there() {
    let (_scratch, dir, fd) = cache(&package_bytes());
    fs::remove_file(dir.join(FILE)).unwrap();
    assert_eq!(
        file_problem(planned().check_file_owned_by(&fd, me())),
        FileProblem::Missing
    );
}

#[test]
fn a_link_in_place_of_the_file_is_never_followed() {
    let (_scratch, dir, fd) = cache(&package_bytes());
    // A link to a file with the right bytes is still refused.
    let real = dir.join("real");
    fs::rename(dir.join(FILE), &real).unwrap();
    symlink(&real, dir.join(FILE)).unwrap();
    assert_eq!(
        file_problem(planned().check_file_owned_by(&fd, me())),
        FileProblem::Link
    );
}

#[test]
fn a_folder_in_place_of_the_file_is_refused() {
    let (_scratch, dir, fd) = cache(&package_bytes());
    fs::remove_file(dir.join(FILE)).unwrap();
    fs::create_dir(dir.join(FILE)).unwrap();
    assert_eq!(
        file_problem(planned().check_file_owned_by(&fd, me())),
        FileProblem::NotRegular
    );
}

#[test]
fn the_downloaded_file_must_have_the_expected_owner() {
    let (_scratch, _dir, fd) = cache(&package_bytes());
    assert_eq!(
        file_problem(planned().check_file_owned_by(&fd, me() + 1)),
        FileProblem::Owner {
            found: me(),
            expected: me() + 1
        }
    );
}

#[test]
fn the_downloaded_file_must_not_be_writable_by_others() {
    for mode in [0o664, 0o646, 0o666] {
        let (_scratch, dir, fd) = cache(&package_bytes());
        fs::set_permissions(dir.join(FILE), fs::Permissions::from_mode(mode)).unwrap();
        assert_eq!(
            file_problem(planned().check_file_owned_by(&fd, me())),
            FileProblem::Writable,
            "{mode:o}"
        );
    }
}

#[test]
fn the_checksum_read_is_bounded() {
    let (_scratch, _dir, fd) = cache(&package_bytes());
    let plan = planned();
    let len = package_bytes().len() as u64;
    assert_eq!(
        check_package_file(&fd, &plan.file, me(), &plan.sha256, len - 1).err(),
        Some(FileProblem::TooLarge)
    );
    assert!(check_package_file(&fd, &plan.file, me(), &plan.sha256, len).is_ok());
}

/// In production the file must be root's: the owner is not a parameter.
#[test]
fn the_production_check_wants_a_root_owned_file() {
    if me() == ROOT_UID {
        return;
    }
    let (_scratch, _dir, fd) = cache(&package_bytes());
    assert_eq!(
        file_problem(planned().check_file(&fd)),
        FileProblem::Owner {
            found: me(),
            expected: ROOT_UID
        }
    );
}

// --- The file's own `.PKGINFO` ----------------------------------------------

/// The plan for a keyring entry whose checksum is that of `bytes` (so only
/// the `.PKGINFO` check can tell), and the result of the file checks on
/// `bytes`.
fn check_package(entry: Entry, bytes: &[u8]) -> Result<(), FileProblem> {
    let entry = entry.with(|e| e.sha256 = Some(sha256_hex(bytes)));
    let plan = Machine::offering(entry).plan().unwrap();
    let (_scratch, _dir, fd) = cache(bytes);
    plan.check_file_owned_by(&fd, me())
        .map_err(|fallback| match fallback.reason {
            FallbackReason::File(problem) => problem,
            other => panic!("{other:?}"),
        })
}

/// A mirror can sign nothing, but it writes the unsigned database: an entry
/// that claims a newer keyring while it carries an old, validly signed
/// file's checksum and signature passes every check of the entry. The file
/// says what it is, as `-S` would compare it.
#[test]
fn an_old_keyring_under_a_newer_entry_is_refused() {
    let old = package_with(&pkginfo_text(
        ARCH_KEYRING.name,
        INSTALLED,
        &["depend = pacman"],
    ));
    assert_eq!(
        check_package(Entry::keyring(), &old),
        Err(FileProblem::PackageInfoMismatch)
    );
}

#[test]
fn the_file_must_be_the_package_its_entry_describes() {
    let keyring =
        |relations: &[&str]| package_with(&pkginfo_text(ARCH_KEYRING.name, OFFERED, relations));
    // The entry as it is, its relations in another order: the same package.
    let entry = Entry::keyring().with(|e| {
        e.depends = vec!["pacman".into(), "gnupg".into()];
        e.provides = vec!["keyring-api=2".into()];
    });
    let bytes = keyring(&[
        "provides = keyring-api=2",
        "depend = gnupg",
        "depend = pacman",
    ]);
    let plan = Machine::with_installed(
        entry.with(|e| e.sha256 = Some(sha256_hex(&bytes))),
        vec![Entry::package("gnupg", "2.4.8-1")],
    )
    .plan()
    .unwrap();
    let (_scratch, _dir, fd) = cache(&bytes);
    assert_eq!(plan.check_file_owned_by(&fd, me()), Ok(()));
    // Anything else the file says than the entry is another package.
    for pkginfo in [
        pkginfo_text("archlinux-keyring-git", OFFERED, &["depend = pacman"]),
        pkginfo_text(ARCH_KEYRING.name, "1:20260909-1", &["depend = pacman"]),
        pkginfo_text(ARCH_KEYRING.name, "20260909-2", &["depend = pacman"]),
        // A dependency the entry hides, or one it adds.
        pkginfo_text(
            ARCH_KEYRING.name,
            OFFERED,
            &["depend = pacman", "depend = sequoia-sq"],
        ),
        pkginfo_text(ARCH_KEYRING.name, OFFERED, &[]),
        pkginfo_text(ARCH_KEYRING.name, OFFERED, &["depend = pacman>=8"]),
        pkginfo_text(
            ARCH_KEYRING.name,
            OFFERED,
            &["depend = pacman", "depend = pacman"],
        ),
        pkginfo_text(
            ARCH_KEYRING.name,
            OFFERED,
            &["depend = pacman", "conflict = gnupg"],
        ),
        pkginfo_text(
            ARCH_KEYRING.name,
            OFFERED,
            &["depend = pacman", "replaces = gnupg"],
        ),
        pkginfo_text(
            ARCH_KEYRING.name,
            OFFERED,
            &["depend = pacman", "provides = gnupg"],
        ),
    ] {
        assert_eq!(
            check_package(Entry::keyring(), &package_with(&pkginfo)),
            Err(FileProblem::PackageInfoMismatch),
            "{pkginfo}"
        );
    }
}

#[test]
fn a_file_whose_pkginfo_cannot_be_read_is_refused() {
    let good = pkginfo_text(ARCH_KEYRING.name, OFFERED, &["depend = pacman"]);
    let mut unreadable = vec![
        // Not zstd.
        crate::test_support::db::gzip(&package_tar(good.as_bytes())),
        package_tar(good.as_bytes()),
        // Data after the frame.
        [package_with(&good), b"trailing".to_vec()].concat(),
        // Cut short.
        package_with(&good)[..package_with(&good).len() / 2].to_vec(),
    ];
    for pkginfo in [
        // A line libalpm would skip, a name or version given twice, a
        // relation that is not understood, no name.
        good.replace("pkgdesc = ", "pkgdesc="),
        format!("{good}pkgname = archlinux-keyring\n"),
        format!("{good}pkgver = {OFFERED}\n"),
        format!("{good}depend = pacman>=\n"),
        good.replace("pkgname = archlinux-keyring\n", ""),
    ] {
        unreadable.push(package_with(&pkginfo));
    }
    // No `.PKGINFO`, or two.
    let mut no_info = tar::Builder::new(Vec::new());
    let mut header = tar::Header::new_ustar();
    header.set_path(".BUILDINFO").unwrap();
    header.set_size(0);
    header.set_cksum();
    no_info.append(&header, &b""[..]).unwrap();
    unreadable.push(zstd(&no_info.into_inner().unwrap()));
    let tar = package_tar(good.as_bytes());
    let end = tar.len() - 1024;
    let twice = [&tar[..end], &package_tar(good.as_bytes())[..]].concat();
    unreadable.push(zstd(&twice));
    for bytes in unreadable {
        assert_eq!(
            check_package(Entry::keyring(), &bytes),
            Err(FileProblem::PackageInfoUnreadable)
        );
    }
}

#[test]
fn the_pkginfo_read_is_bounded() {
    let bytes = package_bytes();
    let read = |unpacked, entries| pkginfo::read(&bytes[..], pkginfo::Limits { unpacked, entries });
    let unpacked = package_tar(
        pkginfo_text(ARCH_KEYRING.name, OFFERED, &["depend = pacman"]).as_bytes(),
    )
    .len() as u64;
    assert!(read(unpacked + 1, 6).is_some());
    assert!(read(unpacked, 6).is_none());
    assert!(read(unpacked + 1, 5).is_none());
    // A `.PKGINFO` over its own bound.
    let big = format!(
        "{}pkgdesc = {}\n",
        pkginfo_text(ARCH_KEYRING.name, OFFERED, &["depend = pacman"]),
        "x".repeat(pkginfo::MAX_PKGINFO_BYTES as usize)
    );
    assert_eq!(
        pkginfo::read(&package_with(&big)[..], pkginfo::Limits::default()),
        None
    );
}

/// The real keyring's `.PKGINFO` (archlinux-keyring 20260909-1), as makepkg
/// wrote it.
#[test]
fn the_real_pkginfo_is_read() {
    let text = "# Generated by makepkg 7.1.0\n# using fakeroot version 1.37.2\n\
        pkgname = archlinux-keyring\npkgbase = archlinux-keyring\nxdata = pkgtype=split\n\
        pkgver = 20260909-1\npkgdesc = Arch Linux PGP keyring\n\
        url = https://gitlab.archlinux.org/archlinux/archlinux-keyring/\n\
        builddate = 1788939927\npackager = Christian Hesse <eworm@archlinux.org>\n\
        size = 1817333\narch = any\nlicense = GPL-3.0-or-later\ndepend = pacman\n\
        makedepend = git\nmakedepend = python\nmakedepend = sequoia-sq\nmakedepend = pkgconf\n\
        makedepend = systemd\nmakedepend = voa\ncheckdepend = python-coverage\n\
        checkdepend = python-pytest\n";
    assert_eq!(
        pkginfo::parse(text.as_bytes()),
        Some(PackageInfo {
            name: "archlinux-keyring".into(),
            version: "20260909-1".into(),
            depends: vec![Depend::parse("pacman").unwrap()],
            conflicts: vec![],
            provides: vec![],
            replaces: vec![],
        })
    );
}

// --- The `.sig` ------------------------------------------------------------

fn signature_path(dir: &Path) -> PathBuf {
    dir.join(format!("{FILE}.sig"))
}

fn temp_path(dir: &Path) -> PathBuf {
    dir.join(format!(".{FILE}.sig.tmp-{}", std::process::id()))
}

#[test]
fn the_signature_is_written_beside_the_file_from_the_entry() {
    let (_scratch, dir, fd) = cache(&package_bytes());
    let plan = planned();
    plan.write_signature(&fd).unwrap();
    let path = signature_path(&dir);
    assert_eq!(fs::read(&path).unwrap(), plan.signature.0);
    let meta = fs::symlink_metadata(&path).unwrap();
    assert!(meta.file_type().is_file());
    assert_eq!(meta.permissions().mode() & 0o777, 0o644);
    assert!(!temp_path(&dir).exists());
    // Written again, it replaces the first.
    fs::write(&path, b"stale").unwrap();
    plan.write_signature(&fd).unwrap();
    assert_eq!(fs::read(&path).unwrap(), plan.signature.0);
}

#[test]
fn a_planted_link_never_redirects_the_signature() {
    let (scratch, dir, fd) = cache(&package_bytes());
    let victim = scratch.path().join("victim");
    fs::write(&victim, b"untouched").unwrap();
    // At the final name: the rename replaces the link itself.
    symlink(&victim, signature_path(&dir)).unwrap();
    planned().write_signature(&fd).unwrap();
    assert!(fs::symlink_metadata(signature_path(&dir))
        .unwrap()
        .file_type()
        .is_file());
    assert_eq!(fs::read(&victim).unwrap(), b"untouched");
    // At the temporary name: removed, never written through.
    fs::remove_file(signature_path(&dir)).unwrap();
    symlink(&victim, temp_path(&dir)).unwrap();
    planned().write_signature(&fd).unwrap();
    assert_eq!(fs::read(&victim).unwrap(), b"untouched");
    assert!(!temp_path(&dir).exists());
    // A stale temporary file is replaced.
    fs::write(temp_path(&dir), b"stale").unwrap();
    planned().write_signature(&fd).unwrap();
    assert_eq!(
        fs::read(signature_path(&dir)).unwrap(),
        planned().signature.0
    );
}

#[test]
fn a_signature_that_cannot_be_written_falls_back() {
    let (_scratch, dir, fd) = cache(&package_bytes());
    // A folder at the final name cannot be renamed over.
    fs::create_dir(signature_path(&dir)).unwrap();
    assert!(matches!(
        file_problem(planned().write_signature(&fd)),
        FileProblem::SignatureNotWritten(_)
    ));
    assert!(!temp_path(&dir).exists());
}

// --- Texts -------------------------------------------------------------------

const ENGLISH_CONSENT: &str = "The keys that verify your software need updating first";
const ENGLISH_BUTTON: &str = "Update keys";
const FRENCH_CONSENT: &str =
    "Les clés qui vérifient vos logiciels doivent d’abord être mises à jour";
const FRENCH_BUTTON: &str = "Mettre à jour les clés";
const FRENCH_FALLBACK: &str =
    "Les clés de sécurité n’ont pas été actualisées. Rien n’a été modifié.";

/// What a keyring text must never hold: a command to type, or a word that
/// sends the person to one.
const NO_COMMAND: &[&str] = &[
    "sudo",
    "pacman -",
    "pacman-key",
    " -s",
    " -q",
    " -u",
    " --",
    "&&",
    "/usr/",
    "command",
    "commande",
    "terminal",
];

fn assert_no_command(text: &str) {
    let lower = text.to_lowercase();
    for banned in NO_COMMAND {
        assert!(!lower.contains(banned), "`{banned}` in: {text}");
    }
}

/// The consent says in words what root does, with the short button: never
/// the commands the helper runs, nor the key the offer names.
#[test]
fn the_consent_screen_says_in_words_what_root_does() {
    let plan = planned();
    let en = plan.consent_text(&I18n::builtin_for("en"));
    assert_eq!(en.basic, ENGLISH_CONSENT);
    assert_eq!(en.button.as_deref(), Some(ENGLISH_BUTTON));
    assert!(en.detail.contains("Arch’s keys"), "{}", en.detail);
    // A fact, never a promise to fetch the key: it may not be in the keyring.
    assert!(!en.detail.contains("get the"), "{}", en.detail);
    let fr = plan.consent_text(&I18n::builtin_for("fr"));
    assert!(!fr.detail.contains("obtenir"), "{}", fr.detail);
    assert_eq!(fr.basic, french_typography(FRENCH_CONSENT));
    assert_eq!(fr.button.as_deref(), Some(FRENCH_BUTTON));
    assert!(fr.detail.contains("clés d’Arch"), "{}", fr.detail);
    for text in [&en, &fr] {
        assert!(!text.detail.contains(KEY_ID) && !text.detail.contains(UID));
        assert_no_command(&text.detail);
    }
}

/// The Basic half of the consent never says "keyring" or "trousseau", nor
/// the package: that is for the detail.
#[test]
fn the_basic_consent_has_no_jargon() {
    let plan = planned();
    for tag in ["en", "fr"] {
        let text = plan.consent_text(&I18n::builtin_for(tag));
        let basic = [Some(text.basic.as_str()), text.button.as_deref()];
        for shown in basic.into_iter().flatten() {
            let lower = shown.to_lowercase();
            for word in ["keyring", "key ring", "trousseau", "archlinux", "pacman"] {
                assert!(!lower.contains(word), "{tag}: {shown} ({word})");
            }
        }
        assert!(text.detail.to_lowercase().contains(if tag == "en" {
            "keyring"
        } else {
            "trousseau"
        }));
    }
}

#[test]
fn the_fallback_screen_says_why_and_never_a_command() {
    let fallback = Fallback {
        reason: FallbackReason::NotNewer {
            offered: ShownText::new(OFFERED),
            installed: ShownText::new(INSTALLED),
        },
        key: the_key(),
    };
    for tag in ["en", "fr"] {
        let i18n = I18n::builtin_for(tag);
        let text = fallback.text(&i18n);
        assert!(
            text.detail.contains(&fallback.reason.text(&i18n)),
            "{}",
            text.detail
        );
        assert!(
            text.detail.contains(KEY_ID) && text.detail.contains(UID),
            "{}",
            text.detail
        );
        assert!(text.detail.contains(OFFERED) && text.detail.contains(INSTALLED));
        assert_no_command(&text.basic);
        assert_no_command(&text.detail);
        assert_eq!(text.button, None);
    }
    assert_eq!(
        fallback.text(&I18n::builtin_for("fr")).basic,
        french_typography(FRENCH_FALLBACK)
    );
    assert_eq!(
        fallback.text(&I18n::builtin_for("en")).basic,
        "The security keys couldn’t be updated. Nothing was changed."
    );
    // Without a uid, nothing dangles.
    let bare = Fallback {
        key: MissingKey {
            key_id: ShownText::new(KEY_ID),
            uid: None,
        },
        ..fallback
    };
    let text = bare.text(&I18n::builtin_for("en"));
    assert!(
        text.detail.contains(&format!("{KEY_ID},")) || text.detail.contains(&format!("{KEY_ID} "))
    );
    assert!(!text.detail.contains("()"));
}

/// The two ends after a confirmed install that did not finish: each its
/// own screen, neither with jargon in Basic nor a command anywhere; the
/// fallback keeps its own.
#[test]
fn the_keyring_changed_and_uncertain_screens_are_their_own() {
    assert_eq!(KeyringEnded::Fallback.text(&I18n::builtin_for("en")), None);
    for tag in ["en", "fr"] {
        let i18n = I18n::builtin_for(tag);
        let changed = KeyringEnded::KeysChanged.text(&i18n).unwrap();
        let uncertain = KeyringEnded::Uncertain.text(&i18n).unwrap();
        assert_eq!(changed.basic, i18n.t(keys::PLAN_KEYRING_CHANGED_BASIC));
        assert_eq!(changed.detail, i18n.t(keys::PLAN_KEYRING_CHANGED_DETAIL));
        assert_eq!(uncertain.basic, i18n.t(keys::PLAN_KEYRING_UNCERTAIN_BASIC));
        assert_eq!(
            uncertain.detail,
            i18n.t(keys::PLAN_KEYRING_UNCERTAIN_DETAIL)
        );
        assert_ne!(changed.basic, uncertain.basic);
        for text in [&changed, &uncertain] {
            assert_no_command(&text.basic);
            assert_no_command(&text.detail);
            assert_eq!(text.button, None);
            let lower = text.basic.to_lowercase();
            for word in ["keyring", "trousseau", "archlinux", "pacman"] {
                assert!(!lower.contains(word), "{tag}: {} ({word})", text.basic);
            }
        }
    }
    assert_eq!(
        KeyringEnded::Uncertain
            .text(&I18n::builtin_for("fr"))
            .unwrap()
            .basic,
        french_typography("Les clés de sécurité sont peut-être à jour, pas le reste. Réessayez.")
    );
}

/// Every reason, in both languages, is a sentence of its own catalog, with
/// its values filled.
#[test]
fn every_reason_has_its_own_text() {
    let reasons = [
        FallbackReason::AlreadyTried,
        FallbackReason::HelperDbUnreadable,
        FallbackReason::LocalDbUnreadable,
        FallbackReason::NotInRepo,
        FallbackReason::UnreadableEntry,
        FallbackReason::BadFileName,
        FallbackReason::NoSignature,
        FallbackReason::BadSignature,
        FallbackReason::NoChecksum,
        FallbackReason::BadChecksum,
        FallbackReason::NotInstalled,
        FallbackReason::NotNewer {
            offered: ShownText::new("2-1"),
            installed: ShownText::new("3-1"),
        },
        FallbackReason::UnmetDependency(Depend::parse("gnupg>=2.4").unwrap()),
        FallbackReason::Conflict(name("old-keys")),
        FallbackReason::Replaces(name("old-keys")),
        FallbackReason::File(FileProblem::Missing),
        FallbackReason::File(FileProblem::Link),
        FallbackReason::File(FileProblem::Owner {
            found: 1000,
            expected: 0,
        }),
        FallbackReason::File(FileProblem::TooLarge),
        FallbackReason::File(FileProblem::ChecksumMismatch),
        FallbackReason::File(FileProblem::PackageInfoUnreadable),
        FallbackReason::File(FileProblem::PackageInfoMismatch),
        FallbackReason::File(FileProblem::Io(io::ErrorKind::Other)),
        FallbackReason::File(FileProblem::SignatureNotWritten(io::ErrorKind::Other)),
    ];
    for tag in ["en", "fr"] {
        let i18n = I18n::builtin_for(tag);
        let texts: Vec<String> = reasons.iter().map(|r| r.text(&i18n)).collect();
        for text in &texts {
            assert!(
                !text.contains("store.plan") && !text.contains("{{"),
                "{text}"
            );
        }
        let mut unique = texts.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(
            unique.len(),
            texts.len(),
            "{tag}: two reasons read the same"
        );
        assert!(texts[3].contains("core") && texts[3].contains(ARCH_KEYRING.name));
        assert!(texts[11].contains("2-1") && texts[11].contains("3-1"));
        assert!(texts[12].contains("gnupg>=2.4"));
        assert!(texts[13].contains("old-keys") && texts[14].contains("old-keys"));
    }
}

/// No keyring text says it is done and the update goes on (the update is
/// planned again, and that plan speaks for itself), and none names a key
/// command. No text about the keys, the action's ends and the plan's
/// refusal included, gives a command to type.
#[test]
fn no_keyring_text_claims_success_or_names_a_key_command() {
    for tag in ["en", "fr"] {
        let i18n = I18n::builtin_for(tag);
        let about_keys = keys::ALL.iter().filter(|key| {
            let path = key.path();
            path.starts_with("store.plan.keyring.")
                || path.starts_with("store.action.failure.keyring")
                || path.starts_with("store.action.end.detail.keyring")
                || path.starts_with("store.plan.refused.key_import.")
        });
        let mut seen = 0;
        for key in about_keys {
            assert_no_command(&i18n.t(*key));
            seen += 1;
        }
        // The consent's four, the fallback's, the ends' and the refusal's.
        assert!(seen >= 14, "{tag}: {seen}");
    }
    for tag in ["en", "fr"] {
        let i18n = I18n::builtin_for(tag);
        for key in keys::ALL
            .iter()
            .filter(|key| key.path().starts_with("store.plan.keyring."))
        {
            let text = i18n.t(*key).to_lowercase();
            for banned in [
                "done,",
                "updated,",
                "continuing",
                "success",
                "terminé",
                "réussi",
                "c’est fait",
                "pacman-key",
                "--populate",
                "--recv-keys",
                "--lsign-key",
            ] {
                assert!(!text.contains(banned), "{}: {text}", key.path());
            }
        }
    }
}
