use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};

use super::*;
use crate::helper::root::DIR_FLAGS;
use crate::test_support::Scratch;

/// A tree with an export folder, and a destination folder.
struct Bench {
    scratch: Scratch,
}

impl Bench {
    fn new(label: &str) -> Self {
        let scratch = Scratch::new(label);
        fs::create_dir_all(scratch.path().join("tree/hyprnux/export")).unwrap();
        fs::set_permissions(
            scratch.path().join("tree/hyprnux/export"),
            fs::Permissions::from_mode(0o700),
        )
        .unwrap();
        fs::create_dir(scratch.path().join("dest")).unwrap();
        Self { scratch }
    }

    fn export(&self) -> PathBuf {
        self.scratch.path().join("tree/hyprnux/export")
    }

    fn dest(&self) -> PathBuf {
        self.scratch.path().join("dest")
    }

    fn put(&self, name: &str, bytes: &[u8]) {
        fs::write(self.export().join(name), bytes).unwrap();
    }

    fn collect_with(&self, expect: Expect<'_>, budget: &mut u64) -> Result<Collected, Stop> {
        let tree = open(&self.scratch.path().join("tree"));
        let dest = open(&self.dest());
        collect(tree.as_fd(), owner(), expect, dest.as_fd(), budget)
    }

    fn collect(&self, expect: Expect<'_>) -> Result<Collected, Stop> {
        self.collect_with(expect, &mut (8 << 30))
    }
}

fn open(path: &Path) -> OwnedFd {
    rustix::fs::open(path, DIR_FLAGS, Mode::empty()).unwrap()
}

fn owner() -> u32 {
    rustix::process::geteuid().as_raw()
}

fn export_refused() -> Result<Collected, Stop> {
    Err(super::export_refused())
}

fn failed(reason: AurReason) -> Result<Collected, Stop> {
    Err(super::failed(reason))
}

fn sha256(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

fn file_source(index: usize, name: &str, sum: SourceSum) -> FetchSource {
    pinned_source(index, name, Some(sum))
}

fn pinned_source(index: usize, name: &str, sum: Option<SourceSum>) -> FetchSource {
    FetchSource {
        index,
        kind: FetchKind::File {
            name: name.parse().unwrap(),
            sum,
        },
    }
}

fn sha256_hex(bytes: &[u8]) -> Sha256Hex {
    Sha256Hex::from_bytes(sha256(bytes))
}

const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";
const TREE: &str = "89abcdef0123456789abcdef0123456789abcdef";

#[test]
fn nspawn_s_ranges_only() {
    assert_eq!(check_range(0x0008_0000), Some(0x0008_0000));
    assert_eq!(check_range(0x6fff_0000), Some(0x6fff_0000));
    for uid in [0, 1000, 0x0007_0000, 0x0008_0001, 0x7000_0000, u32::MAX] {
        assert_eq!(check_range(uid), None, "{uid:#x}");
    }
}

#[test]
fn a_tree_outside_nspawn_s_ranges_is_refused() {
    // A folder this test owns: its owner is no range nspawn picks.
    let scratch = Scratch::new("aur-export-range");
    let tree = open(scratch.path());
    assert_eq!(check_range(owner()), None);
    assert_eq!(container_range(tree.as_fd()), Err(super::export_refused()));
}

#[test]
fn an_evaluation_exports_srcinfo_alone() {
    let bench = Bench::new("aur-export-eval");
    bench.put("srcinfo", b"pkgbase = foo\n");
    assert_eq!(
        bench.collect(Expect::Evaluate),
        Ok(Collected::Evaluate(b"pkgbase = foo\n".to_vec()))
    );
    bench.put("extra", b"");
    assert_eq!(bench.collect(Expect::Evaluate), export_refused());
}

#[test]
fn an_empty_or_oversized_srcinfo_export() {
    let bench = Bench::new("aur-export-eval-size");
    assert_eq!(bench.collect(Expect::Evaluate), export_refused());
    let file = fs::File::create(bench.export().join("srcinfo")).unwrap();
    file.set_len(SRCINFO_MAX + 1).unwrap();
    assert_eq!(bench.collect(Expect::Evaluate), export_refused());
}

#[test]
fn links_fifos_and_hard_links_are_refused() {
    let bench = Bench::new("aur-export-link");
    fs::write(bench.scratch.path().join("secret"), b"x").unwrap();
    symlink(
        bench.scratch.path().join("secret"),
        bench.export().join("srcinfo"),
    )
    .unwrap();
    assert_eq!(bench.collect(Expect::Evaluate), export_refused());

    let bench = Bench::new("aur-export-hardlink");
    fs::write(bench.scratch.path().join("secret"), b"x").unwrap();
    fs::hard_link(
        bench.scratch.path().join("secret"),
        bench.export().join("srcinfo"),
    )
    .unwrap();
    assert_eq!(bench.collect(Expect::Evaluate), export_refused());

    let bench = Bench::new("aur-export-fifo");
    rustix::fs::mknodat(
        rustix::fs::CWD,
        bench.export().join("srcinfo"),
        FileType::Fifo,
        Mode::from_raw_mode(0o600),
        0,
    )
    .unwrap();
    assert_eq!(bench.collect(Expect::Evaluate), export_refused());

    let bench = Bench::new("aur-export-dir");
    fs::create_dir(bench.export().join("srcinfo")).unwrap();
    assert_eq!(bench.collect(Expect::Evaluate), export_refused());
}

#[test]
fn the_export_folder_is_reached_beneath_without_links() {
    // `hyprnux` a link to a folder elsewhere.
    let bench = Bench::new("aur-export-beneath");
    let tree = bench.scratch.path().join("tree");
    fs::rename(tree.join("hyprnux"), bench.scratch.path().join("moved")).unwrap();
    symlink(bench.scratch.path().join("moved"), tree.join("hyprnux")).unwrap();
    fs::write(bench.scratch.path().join("moved/export/srcinfo"), b"x").unwrap();
    assert_eq!(bench.collect(Expect::Evaluate), export_refused());

    // A relative link that stays beneath is refused all the same.
    let bench = Bench::new("aur-export-relative");
    let hyprnux = bench.scratch.path().join("tree/hyprnux");
    fs::rename(hyprnux.join("export"), hyprnux.join("real")).unwrap();
    symlink("real", hyprnux.join("export")).unwrap();
    assert_eq!(bench.collect(Expect::Evaluate), export_refused());

    // No export folder.
    let bench = Bench::new("aur-export-missing");
    fs::remove_dir(bench.export()).unwrap();
    assert_eq!(bench.collect(Expect::Evaluate), export_refused());
}

#[test]
fn the_export_folder_is_r_s_and_0700() {
    let bench = Bench::new("aur-export-mode");
    bench.put("srcinfo", b"x");
    fs::set_permissions(bench.export(), fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(bench.collect(Expect::Evaluate), export_refused());
    fs::set_permissions(bench.export(), fs::Permissions::from_mode(0o700)).unwrap();
    // Another owner: R is not who wrote it.
    let tree = open(&bench.scratch.path().join("tree"));
    let dest = open(&bench.dest());
    assert_eq!(
        collect(
            tree.as_fd(),
            owner() + 1,
            Expect::Evaluate,
            dest.as_fd(),
            &mut 1
        ),
        export_refused()
    );
}

/// An entry is R's own: `collect` compares the folder and every entry to
/// the one R, and a test cannot chown, so the entry is opened by itself
/// under an R it is not owned by.
#[test]
fn an_entry_of_another_owner_is_refused() {
    let bench = Bench::new("aur-export-entry-owner");
    bench.put("srcinfo", b"x");
    let export = open(&bench.export());
    assert!(open_entry(export.as_fd(), "srcinfo", owner()).is_ok());
    assert_eq!(
        open_entry(export.as_fd(), "srcinfo", owner() + 1).map(|_| ()),
        Err(super::export_refused())
    );
}

#[test]
fn a_fetched_file_lands_under_its_name_with_its_sum_checked() {
    let bench = Bench::new("aur-export-fetch");
    bench.put("file-0", b"tarball");
    bench.put("file-2", b"other");
    let mut b2 = Blake2b512::new();
    b2.update(b"other");
    let sources = [
        file_source(0, "foo-1.0.tar.gz", SourceSum::Sha256(sha256(b"tarball"))),
        file_source(2, "bar.zip", SourceSum::B2(b2.finalize())),
    ];
    let mut budget = 100;
    assert_eq!(
        bench.collect_with(Expect::Fetch(&sources), &mut budget),
        Ok(Collected::Fetch(vec![
            Fetched::File {
                index: 0,
                bytes: 7,
                sha256: sha256_hex(b"tarball"),
            },
            Fetched::File {
                index: 2,
                bytes: 5,
                sha256: sha256_hex(b"other"),
            },
        ]))
    );
    assert_eq!(budget, 88);
    assert_eq!(
        fs::read(bench.dest().join("foo-1.0.tar.gz")).unwrap(),
        b"tarball"
    );
    let mode = fs::metadata(bench.dest().join("bar.zip"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o7777, 0o644);
}

/// A source with no sum the recipe gives: copied, and its sha256 is the
/// pin; the same bytes with a sum that does not match still refuse.
#[test]
fn a_source_with_no_sum_is_pinned_by_its_sha256() {
    let bench = Bench::new("aur-export-pin");
    bench.put("file-0", b"tarball");
    let sources = [pinned_source(0, "foo.tar.gz", None)];
    let mut budget = 100;
    assert_eq!(
        bench.collect_with(Expect::Fetch(&sources), &mut budget),
        Ok(Collected::Fetch(vec![Fetched::File {
            index: 0,
            bytes: 7,
            sha256: sha256_hex(b"tarball"),
        }]))
    );
    assert_eq!(
        fs::read(bench.dest().join("foo.tar.gz")).unwrap(),
        b"tarball"
    );
}

#[test]
fn a_wrong_sum_refuses_source_checksum() {
    let bench = Bench::new("aur-export-sum");
    bench.put("file-0", b"tarball");
    let sum: [u8; 64] = Sha512::digest(b"tarbal").into();
    let sources = [file_source(0, "foo.tar.gz", SourceSum::Sha512(sum))];
    assert_eq!(
        bench.collect(Expect::Fetch(&sources)),
        failed(AurReason::SourceChecksum)
    );
    let right: [u8; 64] = Sha512::digest(b"tarball").into();
    let bench = Bench::new("aur-export-sum512");
    bench.put("file-0", b"tarball");
    let sources = [file_source(0, "foo.tar.gz", SourceSum::Sha512(right))];
    assert!(bench.collect(Expect::Fetch(&sources)).is_ok());
}

#[test]
fn a_fetch_exports_exactly_its_declared_names() {
    let sources = [file_source(
        0,
        "foo.tar.gz",
        SourceSum::Sha256(sha256(b"x")),
    )];
    let bench = Bench::new("aur-export-fetch-missing");
    assert_eq!(
        bench.collect(Expect::Fetch(&sources)),
        failed(AurReason::FetchFailed)
    );
    let bench = Bench::new("aur-export-fetch-extra");
    bench.put("file-0", b"x");
    bench.put("file-1", b"x");
    assert_eq!(bench.collect(Expect::Fetch(&sources)), export_refused());
    let bench = Bench::new("aur-export-fetch-name");
    bench.put("file-0", b"x");
    bench.put("file-00", b"x");
    assert_eq!(bench.collect(Expect::Fetch(&sources)), export_refused());
}

#[test]
fn the_sources_budget_and_cap_hold() {
    let bench = Bench::new("aur-export-budget");
    bench.put("file-0", b"tarball");
    let sources = [file_source(
        0,
        "foo.tar.gz",
        SourceSum::Sha256(sha256(b"tarball")),
    )];
    assert_eq!(
        bench.collect_with(Expect::Fetch(&sources), &mut 6),
        failed(AurReason::SourceTooLarge)
    );
    let bench = Bench::new("aur-export-cap");
    let file = fs::File::create(bench.export().join("file-0")).unwrap();
    file.set_len(SOURCE_MAX + 1).unwrap();
    assert_eq!(
        bench.collect_with(Expect::Fetch(&sources), &mut { u64::MAX }),
        failed(AurReason::SourceTooLarge)
    );
}

#[test]
fn a_git_source_exports_its_bundle_commit_and_tree() {
    let sources = [FetchSource {
        index: 1,
        kind: FetchKind::Git,
    }];
    let bench = Bench::new("aur-export-git");
    bench.put("bundle-1", b"bundle bytes");
    bench.put("commit-1", COMMIT.as_bytes());
    bench.put("tree-1", TREE.as_bytes());
    assert_eq!(
        bench.collect(Expect::Fetch(&sources)),
        Ok(Collected::Fetch(vec![Fetched::Git {
            index: 1,
            bundle_sha256: Sha256Hex::from_bytes(sha256(b"bundle bytes")),
            bundle_bytes: 12,
            commit: COMMIT.parse().unwrap(),
            tree: TREE.parse().unwrap(),
        }]))
    );
    assert_eq!(
        fs::read(bench.dest().join("bundle-1")).unwrap(),
        b"bundle bytes"
    );
    // The object names are never copied.
    assert!(!bench.dest().join("commit-1").exists());

    for (commit, tree) in [
        (format!("{COMMIT}\n"), TREE.to_string()),
        (COMMIT.to_uppercase(), TREE.to_string()),
        (COMMIT[..39].to_string(), TREE.to_string()),
        (COMMIT.to_string(), "ab".repeat(32)),
    ] {
        let bench = Bench::new("aur-export-git-bad");
        bench.put("bundle-1", b"b");
        bench.put("commit-1", commit.as_bytes());
        bench.put("tree-1", tree.as_bytes());
        assert_eq!(
            bench.collect(Expect::Fetch(&sources)),
            export_refused(),
            "{commit:?}"
        );
    }

    let bench = Bench::new("aur-export-git-missing");
    bench.put("bundle-1", b"b");
    bench.put("commit-1", COMMIT.as_bytes());
    assert_eq!(
        bench.collect(Expect::Fetch(&sources)),
        failed(AurReason::GitFetchFailed)
    );
}

#[test]
fn a_build_exports_package_files_only() {
    let bench = Bench::new("aur-export-build");
    bench.put("foo-1.0-1-x86_64.pkg.tar.zst", b"pkg");
    bench.put("foo-debug-1.0-1-x86_64.pkg.tar.zst", b"dbg");
    let got = bench.collect(Expect::Build).unwrap();
    assert_eq!(
        got,
        Collected::Build(vec![
            Exported {
                file: "foo-1.0-1-x86_64.pkg.tar.zst".parse().unwrap(),
                sha256: Sha256Hex::from_bytes(sha256(b"pkg")),
                size: 3,
            },
            Exported {
                file: "foo-debug-1.0-1-x86_64.pkg.tar.zst".parse().unwrap(),
                sha256: Sha256Hex::from_bytes(sha256(b"dbg")),
                size: 3,
            },
        ])
    );
    // The same name again (another node's) refuses.
    assert_eq!(bench.collect(Expect::Build), export_refused());

    for name in [
        "foo-1.0-1-x86_64.pkg.tar.xz",
        "-foo.pkg.tar.zst",
        ".pkg.tar.zst",
        "notes",
    ] {
        let bench = Bench::new("aur-export-build-name");
        bench.put(name, b"x");
        assert_eq!(bench.collect(Expect::Build), export_refused(), "{name}");
    }
    let bench = Bench::new("aur-export-build-none");
    assert_eq!(bench.collect(Expect::Build), export_refused());

    let bench = Bench::new("aur-export-build-many");
    for i in 0..=PACKAGES_MAX {
        bench.put(&format!("foo{i}-1-1-x86_64.pkg.tar.zst"), b"x");
    }
    assert_eq!(bench.collect(Expect::Build), export_refused());
}
