//! The AppStream fetch on sandboxes: the package and its archive are built
//! in the test (`tests/fixtures/appstream/PROVENANCE.md`), the mirror is a
//! `FixtureNet`, gpgv is `tests/fixtures/fake-gpgv` through the stand-in
//! runner (or a fixture runner that counts its runs), and the cache a
//! scratch folder. Nothing reads the real system, its keyring or the
//! network; no real gpgv runs.

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use base64::Engine as _;

use super::*;
use crate::backend::pacman::backend::{probe, CheckOutcome};
use crate::backend::pacman::conf::{read_repo_order, PACMAN_CONF_DUMP};
use crate::backend::pacman::sigcheck::{parse_status, read_revoked, Fingerprint, Sealed, SignedBy};
use crate::net::fixture::{FixtureFailure, FixtureNet, Reply};
use crate::net::request::CallKind;
use crate::process::{ExitKind, FixtureAnswer, FixtureExec, GPGV_VERIFY};
use crate::test_support::keyring::{pkginfo_text, sha256_hex, zstd};
use crate::test_support::{conf_dump, conf_dump_exec, pacman_sandbox, PacmanSandbox, TestPkg};

const OLD: &str = "20261001-1";
const NEW: &str = "20261002-1";
const HOST: &str = "mirror.example.org";
/// `fake-gpgv`'s keys.
const PRIMARY: &str = "0123456789ABCDEF0123456789ABCDEF01234567";
const SUBKEY: &str = "89ABCDEF0123456789ABCDEF0123456789ABCDEF";
const XML: &str = "usr/share/swcatalog/xml/extra.xml.gz";
const PNG: &str = "usr/share/swcatalog/icons/archlinux-arch-extra/64x64/org.example.Viewer.png";
/// Past 100 bytes: written with the ustar prefix, as makepkg does.
const JXL: &str = "usr/share/swcatalog/icons/archlinux-arch-extra/128x128@2/\
                   org.example.AVeryLongApplicationIdentifier.WithSeveralParts.jxl";
const ICONS: &str = "usr/share/swcatalog/icons/archlinux-arch-extra";

// ---------------------------------------------------------------------------
// The archive, by hand.

/// One raw tar member: its path as written, its type byte, its data, and
/// the size its header claims (the data's unless set).
#[derive(Clone)]
struct Member {
    path: String,
    kind: u8,
    data: Vec<u8>,
    claimed: Option<u64>,
}

fn file(path: &str, data: &[u8]) -> Member {
    raw(path, b'0', data)
}

fn folder(path: &str) -> Member {
    raw(path, b'5', b"")
}

fn raw(path: &str, kind: u8, data: &[u8]) -> Member {
    Member {
        path: path.to_string(),
        kind,
        data: data.to_vec(),
        claimed: None,
    }
}

/// A header that claims `size` bytes, with none after it.
fn claiming(path: &str, size: u64) -> Member {
    Member {
        claimed: Some(size),
        ..file(path, b"")
    }
}

/// The members of a good package at `version`, in makepkg's order.
fn members(version: &str) -> Vec<Member> {
    vec![
        file(
            ".BUILDINFO",
            b"format = 2\npkgname = archlinux-appstream-data\n",
        ),
        file(".MTREE", b"\x1f\x8b not read"),
        file(".PKGINFO", pkginfo_text(PACKAGE, version, &[]).as_bytes()),
        folder("usr/"),
        folder("usr/share/"),
        folder("usr/share/swcatalog/"),
        folder("usr/share/swcatalog/icons/"),
        folder(&format!("{ICONS}/")),
        folder(&format!("{ICONS}/128x128@2/")),
        file(JXL, b"\xff\x0a a jxl icon"),
        folder(&format!("{ICONS}/64x64/")),
        file(PNG, b"\x89PNG\r\n\x1a\n a png icon"),
        folder("usr/share/swcatalog/xml/"),
        file(XML, &crate::test_support::db::gzip(b"<components/>")),
    ]
}

/// The members as a tar, with its two end blocks.
fn tar(members: &[Member]) -> Vec<u8> {
    let mut out = Vec::new();
    for member in members {
        let mut header = tar::Header::new_ustar();
        let path = member.path.as_bytes();
        if path.len() <= 100 {
            header.as_old_mut().name[..path.len()].copy_from_slice(path);
        } else {
            let split = member
                .path
                .match_indices('/')
                .map(|(at, _)| at)
                .find(|at| *at <= 155 && path.len() - at - 1 <= 100)
                .expect("a path that fits a ustar header");
            let ustar = header.as_ustar_mut().unwrap();
            ustar.prefix[..split].copy_from_slice(&path[..split]);
            ustar.name[..path.len() - split - 1].copy_from_slice(&path[split + 1..]);
        }
        header.as_mut_bytes()[156] = member.kind;
        header.set_size(member.claimed.unwrap_or(member.data.len() as u64));
        header.set_mode(if member.kind == b'5' { 0o755 } else { 0o644 });
        header.set_mtime(1_789_000_000);
        header.set_cksum();
        out.extend_from_slice(header.as_bytes());
        out.extend_from_slice(&member.data);
        out.resize(out.len().next_multiple_of(512), 0);
    }
    out.resize(out.len() + 1024, 0);
    out
}

/// What the files outside the dot files add up to (`%ISIZE%`).
fn installed_size(members: &[Member]) -> u64 {
    members
        .iter()
        .filter(|member| member.kind == b'0' && !member.path.starts_with('.'))
        .map(|member| member.data.len() as u64)
        .sum()
}

/// A zstd block written by hand.
enum Block<'a> {
    Raw(&'a [u8]),
    /// One byte, repeated.
    Run(u8, u32),
}

/// A 1 MiB window (log 20): the descriptor byte of a frame header.
const WINDOW_1_MIB: u8 = 10 << 3;
/// A 2 GiB window (log 31).
const WINDOW_2_GIB: u8 = 21 << 3;
const BLOCK_MAX: usize = 128 * 1024;

/// One zstd frame of these blocks: no content size, no checksum.
fn frame(window: u8, blocks: &[Block]) -> Vec<u8> {
    let mut out = vec![0x28, 0xB5, 0x2F, 0xFD, 0x00, window];
    for (at, block) in blocks.iter().enumerate() {
        let last = u32::from(at + 1 == blocks.len());
        let (kind, size, body): (u32, u32, &[u8]) = match block {
            Block::Raw(bytes) => (0, bytes.len() as u32, bytes),
            Block::Run(byte, count) => (1, *count, std::slice::from_ref(byte)),
        };
        out.extend_from_slice(&(last | kind << 1 | size << 3).to_le_bytes()[..3]);
        out.extend_from_slice(body);
    }
    out
}

/// `bytes` as raw blocks of the most a 1 MiB window allows.
fn raw_blocks(bytes: &[u8]) -> Vec<Block<'_>> {
    bytes.chunks(BLOCK_MAX).map(Block::Raw).collect()
}

// ---------------------------------------------------------------------------
// The package, its entry and its mirror.

struct Package {
    version: String,
    bytes: Vec<u8>,
    installed: u64,
}

impl Package {
    fn good(version: &str) -> Self {
        Self::of(version, &members(version))
    }

    fn of(version: &str, members: &[Member]) -> Self {
        Self::from_bytes(version, zstd(&tar(members)), installed_size(members))
    }

    fn from_bytes(version: &str, bytes: Vec<u8>, installed: u64) -> Self {
        Self {
            version: version.to_string(),
            bytes,
            installed,
        }
    }

    fn file(&self) -> String {
        format!("{PACKAGE}-{}-any.pkg.tar.zst", self.version)
    }

    /// What `fake-gpgv` takes for a good signature of `bytes`, as a
    /// `%PGPSIG%`.
    fn signature_of(bytes: &[u8]) -> String {
        let mut signature = vec![0x89];
        signature.extend_from_slice(sha256_hex(bytes).as_bytes());
        base64::engine::general_purpose::STANDARD.encode(signature)
    }

    fn entry(&self) -> TestPkg {
        self.entry_with(&self.file(), &Self::signature_of(&self.bytes))
    }

    /// The entry with its `%FILENAME%` and `%PGPSIG%` given.
    fn entry_with(&self, file: &str, pgpsig: &str) -> TestPkg {
        self.entry_text(&format!(
            "%FILENAME%\n{file}\n\n%NAME%\n{PACKAGE}\n\n%VERSION%\n{}\n\n%DESC%\nArch Linux application database for AppStream-based software centers\n\n%CSIZE%\n{}\n\n%ISIZE%\n{}\n\n%SHA256SUM%\n{}\n\n%PGPSIG%\n{pgpsig}\n\n",
            self.version,
            self.bytes.len(),
            self.installed,
            sha256_hex(&self.bytes),
        ))
    }

    fn entry_text(&self, desc: &str) -> TestPkg {
        TestPkg::sync(PACKAGE, &self.version, "AppStream data").with_desc(desc)
    }

    fn url(&self, repo: &str) -> String {
        format!("https://{HOST}/{repo}/os/x86_64/{}", self.file())
    }

    /// A mirror that serves it from `extra`.
    fn mirror(&self) -> Arc<FixtureNet> {
        Arc::new(self.serving(FixtureNet::new(), "extra"))
    }

    fn serving(&self, net: FixtureNet, repo: &str) -> FixtureNet {
        net.resolve(HOST, &["93.184.215.14"]).reply(
            CallKind::MirrorPackage,
            &self.url(repo),
            Reply::ok(&self.bytes),
        )
    }
}

/// The dump of `repos`, each `Usage = All`.
fn dump(repos: &[&str]) -> String {
    let each: Vec<(&str, &[&str])> = repos.iter().map(|repo| (*repo, &["All"][..])).collect();
    conf_dump(&each)
}

// ---------------------------------------------------------------------------
// The machine and the cache.

struct Bench {
    sandbox: PacmanSandbox,
    cache: CacheDir,
    gpgv: Exec,
}

impl Bench {
    /// A system with `extra` listing `package`, a trusted list naming
    /// `fake-gpgv`'s primary key, an empty revoked list, and `fake-gpgv` as
    /// its gpgv.
    fn new(label: &str) -> Self {
        let sandbox = pacman_sandbox(label, &[("extra", &[])], &[]);
        let base = sandbox.root.base().to_path_buf();
        fs::create_dir_all(base.join("usr/share/pacman/keyrings")).unwrap();
        fs::write(
            base.join("usr/share/pacman/keyrings/archlinux-trusted"),
            format!("{PRIMARY}:4:\n"),
        )
        .unwrap();
        fs::write(
            base.join("usr/share/pacman/keyrings/archlinux-revoked"),
            b"",
        )
        .unwrap();
        fs::write(
            base.join("usr/share/pacman/keyrings/archlinux.gpg"),
            b"armored",
        )
        .unwrap();
        crate::test_support::place_fixture(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fake-gpgv"),
            base.join("usr/bin/gpgv"),
        );
        let cache = CacheDir::Sandbox(sandbox.scratch.path().join("cache"));
        let gpgv = Exec::stand_in(&base);
        Self {
            sandbox,
            cache,
            gpgv,
        }
    }

    fn base(&self) -> PathBuf {
        self.sandbox.root.base().to_path_buf()
    }

    fn offer(&self, repo: &str, entries: &[TestPkg]) {
        self.sandbox.replace_db(repo, entries);
    }

    fn pick(&self, dump: &str) -> Pick {
        let order = read_repo_order(&conf_dump_exec(dump)).unwrap();
        let copy = RuntimeDbCopy::prepare(&self.sandbox.runtime(), &self.sandbox.root).unwrap();
        pick(&copy, &order, trust_root(&self.sandbox.root).as_ref())
    }

    fn fetch(
        &self,
        pick: Pick,
        installed: Option<&str>,
        net: Option<&Net>,
        exec: &Exec,
    ) -> Outcome {
        let trust = trust_root(&self.sandbox.root);
        fetch(
            pick,
            installed,
            &Fetch {
                cache: &self.cache,
                net,
                exec,
                trust: trust.as_ref(),
                cancel: &CancelToken::new(),
            },
        )
    }

    /// `package` offered by `extra` and fetched from its mirror with
    /// `fake-gpgv`.
    fn fetch_offered(&self, package: &Package) -> Outcome {
        self.offer("extra", &[package.entry()]);
        let net = Net::Fixture(package.mirror());
        self.fetch(self.pick(&dump(&["extra"])), None, Some(&net), &self.gpgv)
    }

    fn store(&self) -> PathBuf {
        self.sandbox.scratch.path().join("cache/hyprnux-store")
    }

    fn appstream(&self) -> PathBuf {
        self.store().join(cache::FOLDER)
    }

    fn current(&self) -> PathBuf {
        self.appstream().join(cache::CURRENT)
    }

    fn manifest(&self) -> Manifest {
        serde_json::from_slice(&fs::read(self.current().join(cache::MANIFEST)).unwrap()).unwrap()
    }

    /// The names in `appstream/`.
    fn entries(&self) -> Vec<String> {
        names(&self.appstream())
    }

    /// The key list `name` (revoked or trusted) holds `text`.
    fn revoke(&self, name: &str, text: &str) {
        fs::write(
            self.base().join("usr/share/pacman/keyrings").join(name),
            text,
        )
        .unwrap();
    }

    /// `old` in the cache, then `refused` offered: its fetch fails with
    /// `cause`, leaves no staging folder and `current/` as it was, and
    /// writes nothing beside `appstream/`.
    fn refuses(&self, refused: &Package, cause: Cause) {
        assert_eq!(self.fetch_offered(&Package::good(OLD)), Outcome::Replaced);
        let before = tree(&self.appstream());
        assert_eq!(self.fetch_offered(refused), Outcome::Failed(cause));
        assert_eq!(tree(&self.appstream()), before);
        assert_eq!(self.entries(), [cache::CURRENT]);
        assert_eq!(names(&self.store()), [cache::FOLDER]);
    }
}

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

/// Every entry under `dir`: its mode and, for a file, its bytes; a link is
/// its target.
fn tree(dir: &Path) -> BTreeMap<String, (u32, Vec<u8>)> {
    let mut out = BTreeMap::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(here) = stack.pop() {
        for entry in fs::read_dir(&here).unwrap() {
            let path = entry.unwrap().path();
            let meta = fs::symlink_metadata(&path).unwrap();
            let name = path.strip_prefix(dir).unwrap().display().to_string();
            let data = if meta.file_type().is_symlink() {
                fs::read_link(&path)
                    .unwrap()
                    .into_os_string()
                    .into_encoded_bytes()
            } else if meta.is_dir() {
                stack.push(path.clone());
                Vec::new()
            } else {
                fs::read(&path).unwrap()
            };
            out.insert(name, (meta.mode(), data));
        }
    }
    out
}

/// A runner whose gpgv answers `stdout` with `status`, and counts its runs.
fn gpgv_saying(status: i32, stdout: &str) -> (Arc<FixtureExec>, Exec) {
    let fixture = FixtureExec::new()
        .answering(
            GPGV_VERIFY,
            FixtureAnswer::Output {
                status: ExitKind::Code(status),
                stdout: stdout.as_bytes().to_vec(),
                stderr: Vec::new(),
            },
        )
        .into_shared();
    let exec = Exec::Fixture(Arc::clone(&fixture));
    (fixture, exec)
}

/// `fake-gpgv`'s good status lines.
fn good_status() -> String {
    format!(
        "[GNUPG:] NEWSIG\n\
         [GNUPG:] KEY_CONSIDERED {PRIMARY} 0\n\
         [GNUPG:] SIG_ID fakeSigId0000000000000000 2026-09-10 1757462400\n\
         [GNUPG:] GOODSIG {} Test Packager <packager@example.org>\n\
         [GNUPG:] VALIDSIG {SUBKEY} 2026-09-10 1757462400 0 4 0 22 10 00 {PRIMARY}\n",
        &SUBKEY[24..]
    )
}

fn found(pick: Pick) -> Candidate {
    match pick {
        Pick::Found(candidate) => *candidate,
        other => panic!("expected an entry, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// The whole fetch.

#[test]
fn a_good_package_becomes_the_tree_with_exactly_its_catalogs_and_icons() {
    let bench = Bench::new("appstream-good");
    let package = Package::good(NEW);
    let net = package.mirror();
    bench.offer("extra", &[package.entry()]);
    let outcome = bench.fetch(
        bench.pick(&dump(&["extra"])),
        Some(OLD),
        Some(&Net::Fixture(Arc::clone(&net))),
        &bench.gpgv,
    );
    assert_eq!(outcome, Outcome::Replaced);
    assert_eq!(net.calls(), 1);

    let png = "icons/archlinux-arch-extra/64x64/org.example.Viewer.png";
    let jxl = "icons/archlinux-arch-extra/128x128@2/\
               org.example.AVeryLongApplicationIdentifier.WithSeveralParts.jxl";
    let found = tree(&bench.current());
    let shape: Vec<(&str, u32)> = found
        .iter()
        .map(|(name, (mode, _))| (name.as_str(), mode & 0o7777 | mode & 0o170000))
        .collect();
    assert_eq!(
        shape,
        [
            ("icons", 0o040700),
            ("icons/archlinux-arch-extra", 0o040700),
            ("icons/archlinux-arch-extra/128x128@2", 0o040700),
            (jxl, 0o100600),
            ("icons/archlinux-arch-extra/64x64", 0o040700),
            (png, 0o100600),
            ("manifest.json", 0o100600),
            ("xml", 0o040700),
            ("xml/extra.xml.gz", 0o100600),
        ]
    );
    let all = members(NEW);
    let data = |path: &str| all.iter().find(|m| m.path == path).unwrap().data.clone();
    assert_eq!(found["xml/extra.xml.gz"].1, data(XML));
    assert_eq!(found[png].1, data(PNG));
    assert_eq!(found[jxl].1, data(JXL));

    let manifest = bench.manifest();
    assert_eq!(manifest.version, NEW);
    assert_eq!(manifest.filename, package.file());
    assert_eq!(manifest.sha256, sha256_hex(&package.bytes));
    assert_eq!(manifest.repo, "extra");
    assert_eq!(manifest.fingerprint, PRIMARY);
    assert_eq!((manifest.files, manifest.bytes), (3, package.installed));
    assert!(manifest.extracted_at > 1_700_000_000);
    // Nothing beside the tree, and the folders the user's own, closed.
    assert_eq!(bench.entries(), [cache::CURRENT]);
    assert_eq!(names(&bench.store()), [cache::FOLDER]);
    for dir in [bench.store(), bench.appstream(), bench.current()] {
        assert_eq!(fs::metadata(dir).unwrap().mode() & 0o777, 0o700);
    }

    // The same version again: nothing is fetched or run.
    let again = bench.fetch(
        bench.pick(&dump(&["extra"])),
        None,
        Some(&Net::Fixture(Arc::clone(&net))),
        &Exec::Refuse,
    );
    assert_eq!(again, Outcome::Current);
    assert_eq!(net.calls(), 1);
}

#[test]
fn a_newer_package_takes_the_place_and_the_old_tree_becomes_previous() {
    let bench = Bench::new("appstream-previous");
    assert_eq!(bench.fetch_offered(&Package::good(OLD)), Outcome::Replaced);
    let old = tree(&bench.current());
    assert_eq!(bench.fetch_offered(&Package::good(NEW)), Outcome::Replaced);
    assert_eq!(bench.manifest().version, NEW);
    assert_eq!(tree(&bench.appstream().join(cache::PREVIOUS)), old);
    // One previous tree only.
    let newest = Package::good("20261003-1");
    assert_eq!(bench.fetch_offered(&newest), Outcome::Replaced);
    let previous: Manifest = serde_json::from_slice(
        &fs::read(bench.appstream().join("previous/manifest.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(previous.version, NEW);
    assert_eq!(bench.entries(), [cache::CURRENT, cache::PREVIOUS]);
}

#[test]
fn no_network_an_older_entry_or_a_newer_system_package_fetch_nothing() {
    let bench = Bench::new("appstream-skips");
    let package = Package::good(NEW);
    let net = package.mirror();
    let fixture = Net::Fixture(Arc::clone(&net));
    bench.offer("extra", &[package.entry()]);
    let pick = || bench.pick(&dump(&["extra"]));

    // Offline or metered: the check passes no network.
    assert_eq!(
        bench.fetch(pick(), None, None, &Exec::Refuse),
        Outcome::NoNetwork
    );
    // The installed package is at that version, or newer.
    for installed in [NEW, "20261005-1", "1:20200101-1"] {
        let outcome = bench.fetch(pick(), Some(installed), Some(&fixture), &Exec::Refuse);
        assert_eq!(outcome, Outcome::SystemNewer, "{installed}");
    }
    assert_eq!(net.calls(), 0);
    // The refusing cache seam opens nothing.
    let refusing = Bench {
        cache: CacheDir::Refuse,
        ..Bench::new("appstream-refuse")
    };
    refusing.offer("extra", &[package.entry()]);
    let outcome = refusing.fetch(
        refusing.pick(&dump(&["extra"])),
        None,
        Some(&fixture),
        &Exec::Refuse,
    );
    assert_eq!(outcome, Outcome::Refuse);
    assert!(!refusing.sandbox.scratch.path().join("cache").exists());

    // The cache is newer than the repository: no going back.
    assert_eq!(
        bench.fetch_offered(&Package::good("20261009-1")),
        Outcome::Replaced
    );
    bench.offer("extra", &[package.entry()]);
    let before = tree(&bench.appstream());
    let outcome = bench.fetch(pick(), None, Some(&fixture), &Exec::Refuse);
    assert_eq!(outcome, Outcome::Older);
    assert_eq!(net.calls(), 0);
    assert_eq!(tree(&bench.appstream()), before);
}

#[test]
fn a_package_that_is_not_the_entry_s_never_reaches_gpgv() {
    let bench = Bench::new("appstream-checksum");
    let package = Package::good(NEW);
    let (runner, gpgv) = gpgv_saying(0, &good_status());
    bench.offer("extra", &[package.entry()]);
    // Other bytes, then the right bytes cut short.
    for body in [b"other bytes".to_vec(), package.bytes[..100].to_vec()] {
        let net = Net::Fixture(Arc::new(
            FixtureNet::new().resolve(HOST, &["93.184.215.14"]).reply(
                CallKind::MirrorPackage,
                &package.url("extra"),
                Reply::ok(&body),
            ),
        ));
        let outcome = bench.fetch(bench.pick(&dump(&["extra"])), None, Some(&net), &gpgv);
        assert_eq!(outcome, Outcome::Failed(Cause::Checksum));
    }
    // The right sha256 with another size.
    let lying = package.entry_text(&package.entry().desc.replace(
        &format!("%CSIZE%\n{}\n", package.bytes.len()),
        "%CSIZE%\n5\n",
    ));
    bench.offer("extra", &[lying]);
    let net = Net::Fixture(package.mirror());
    let outcome = bench.fetch(bench.pick(&dump(&["extra"])), None, Some(&net), &gpgv);
    assert_eq!(outcome, Outcome::Failed(Cause::Checksum));
    assert_eq!(runner.runs(), 0);
    assert!(!bench.current().exists());
    assert!(bench.entries().is_empty());
}

#[test]
fn a_server_that_is_no_mirror_url_is_passed_over_and_a_failing_one_gives_way() {
    let bench = Bench::new("appstream-servers");
    let package = Package::good(NEW);
    bench.offer("extra", &[package.entry()]);
    let servers = "[options]\nArchitecture = x86_64\n[extra]\nUsage = All\n\
         Server = file:///srv/extra/os/x86_64\n\
         Server = https://mirror.example.org/extra/os/x86_64?token=1\n\
         Server = https://down.example.org/extra/os/x86_64\n\
         Server = https://mirror.example.org/extra/os/x86_64\n";
    let net = Arc::new(
        package
            .serving(FixtureNet::new(), "extra")
            .resolve("down.example.org", &["93.184.215.15"])
            .fail(
                CallKind::MirrorPackage,
                &format!(
                    "https://down.example.org/extra/os/x86_64/{}",
                    package.file()
                ),
                FixtureFailure::Connect,
            ),
    );
    let outcome = bench.fetch(
        bench.pick(servers),
        None,
        Some(&Net::Fixture(Arc::clone(&net))),
        &bench.gpgv,
    );
    assert_eq!(outcome, Outcome::Replaced);
    let hosts: Vec<String> = net.seen().iter().map(|hop| hop.url.clone()).collect();
    assert_eq!(
        hosts,
        [
            format!(
                "https://down.example.org/extra/os/x86_64/{}",
                package.file()
            ),
            package.url("extra"),
        ]
    );

    // No server answers: nothing changes.
    let bench = Bench::new("appstream-no-server");
    bench.offer("extra", &[package.entry()]);
    let net = Net::Fixture(Arc::new(
        FixtureNet::new().resolve(HOST, &["93.184.215.14"]).fail(
            CallKind::MirrorPackage,
            &package.url("extra"),
            FixtureFailure::Timeout,
        ),
    ));
    let outcome = bench.fetch(bench.pick(&dump(&["extra"])), None, Some(&net), &bench.gpgv);
    assert_eq!(outcome, Outcome::Failed(Cause::Network));
    assert!(bench.entries().is_empty());
}

#[test]
fn a_package_larger_than_the_bound_is_not_downloaded() {
    let bench = Bench::new("appstream-too-large");
    let package = Package::good(NEW);
    let entry = package.entry_text(&package.entry().desc.replace(
        &format!("%CSIZE%\n{}\n", package.bytes.len()),
        &format!("%CSIZE%\n{}\n", MAX_PACKAGE_BYTES + 1),
    ));
    bench.offer("extra", &[entry]);
    let net = package.mirror();
    let outcome = bench.fetch(
        bench.pick(&dump(&["extra"])),
        None,
        Some(&Net::Fixture(Arc::clone(&net))),
        &bench.gpgv,
    );
    assert_eq!(outcome, Outcome::Failed(Cause::Bound));
    assert_eq!(net.calls(), 0);
}

// ---------------------------------------------------------------------------
// The signature.

#[test]
fn a_bad_signature_extracts_nothing_and_keeps_the_tree() {
    let bench = Bench::new("appstream-badsig");
    let package = Package::good(NEW);
    // Signed over other bytes: fake-gpgv says BADSIG and exits 1.
    let entry = package.entry_with(&package.file(), &Package::signature_of(b"other"));
    assert_eq!(bench.fetch_offered(&Package::good(OLD)), Outcome::Replaced);
    let before = tree(&bench.appstream());
    bench.offer("extra", &[entry]);
    let net = Net::Fixture(package.mirror());
    let outcome = bench.fetch(bench.pick(&dump(&["extra"])), None, Some(&net), &bench.gpgv);
    assert_eq!(outcome, Outcome::Failed(Cause::Signature));
    assert_eq!(tree(&bench.appstream()), before);
}

#[test]
fn gpgv_saying_anything_but_one_good_signature_refuses() {
    let good = good_status();
    let with = |extra: &str| format!("{good}{extra}\n");
    let cases = [
        (
            0,
            with("[GNUPG:] ERRSIG 0123456789ABCDEF 1 10 00 1757462400 9 -"),
        ),
        (0, with("[GNUPG:] NO_PUBKEY 0123456789ABCDEF")),
        (0, with("[GNUPG:] EXPKEYSIG 0123456789ABCDEF Test Packager")),
        (0, with("[GNUPG:] REVKEYSIG 0123456789ABCDEF Test Packager")),
        // A status line this check does not know.
        (0, with("[GNUPG:] TRUST_UNDEFINED 0 pgp")),
        // Two signatures in the file.
        (0, format!("{good}{good}")),
        (1, good.clone()),
    ];
    for (status, stdout) in cases {
        let bench = Bench::new("appstream-gpgv-says");
        let (runner, gpgv) = gpgv_saying(status, &stdout);
        let package = Package::good(NEW);
        bench.offer("extra", &[package.entry()]);
        let net = Net::Fixture(package.mirror());
        let outcome = bench.fetch(bench.pick(&dump(&["extra"])), None, Some(&net), &gpgv);
        assert_eq!(outcome, Outcome::Failed(Cause::Signature), "{stdout}");
        assert_eq!(runner.runs(), 1);
        assert!(bench.entries().is_empty(), "{stdout}");
    }
}

#[test]
fn a_key_in_a_revoked_list_refuses_and_an_untrusted_list_refuses_too() {
    // The signing subkey, or its primary key, in any `*-revoked` list.
    for (list, text) in [
        ("archlinux-revoked", format!("{SUBKEY}\n")),
        (
            "hyprnux-revoked",
            format!("{}\n", PRIMARY.to_ascii_lowercase()),
        ),
    ] {
        let bench = Bench::new("appstream-revoked");
        assert_eq!(bench.fetch_offered(&Package::good(OLD)), Outcome::Replaced);
        let before = tree(&bench.appstream());
        bench.revoke(list, &text);
        let outcome = bench.fetch_offered(&Package::good(NEW));
        assert_eq!(outcome, Outcome::Failed(Cause::RevokedKey));
        assert_eq!(tree(&bench.appstream()), before);
        assert_eq!(bench.entries(), [cache::CURRENT]);
    }
    // A list that cannot be read as one.
    let bad_line = Bench::new("appstream-revoked-line");
    bad_line.revoke("archlinux-revoked", "not a fingerprint\n");
    let link = Bench::new("appstream-revoked-link");
    let list = link
        .base()
        .join("usr/share/pacman/keyrings/archlinux-revoked");
    fs::remove_file(&list).unwrap();
    std::os::unix::fs::symlink("/dev/null", &list).unwrap();
    let writable = Bench::new("appstream-revoked-writable");
    let list = writable
        .base()
        .join("usr/share/pacman/keyrings/archlinux-revoked");
    fs::set_permissions(&list, fs::Permissions::from_mode(0o666)).unwrap();
    let large = Bench::new("appstream-revoked-large");
    large.revoke(
        "archlinux-revoked",
        &format!("{SUBKEY}\n").repeat(2000).replace(SUBKEY, PRIMARY),
    );
    let missing = Bench::new("appstream-revoked-missing");
    fs::remove_dir_all(missing.base().join("usr/share/pacman/keyrings")).unwrap();
    for bench in [bad_line, link, writable, large, missing] {
        let package = Package::good(NEW);
        bench.offer("extra", &[package.entry()]);
        let net = Net::Fixture(package.mirror());
        let outcome = bench.fetch(bench.pick(&dump(&["extra"])), None, Some(&net), &bench.gpgv);
        assert_eq!(outcome, Outcome::Failed(Cause::Signature));
        assert!(bench.entries().is_empty());
    }
}

/// The rule of a database's signature: a good
/// signature by a key in no revoked list, whose primary key no `*-trusted`
/// list names (a key root added without signing it), is refused; so is a
/// check whose trusted lists trust nothing.
#[test]
fn a_good_signature_by_a_key_no_list_trusts_refuses() {
    const STRANGER: &str = "FEDCBA9876543210FEDCBA9876543210FEDCBA98";
    // Another key trusted, or only the signing subkey: not the primary.
    for text in [format!("{STRANGER}:4:\n"), format!("{SUBKEY}:4:\n")] {
        let bench = Bench::new("appstream-untrusted");
        assert_eq!(bench.fetch_offered(&Package::good(OLD)), Outcome::Replaced);
        let before = tree(&bench.appstream());
        bench.revoke("archlinux-trusted", &text);
        let outcome = bench.fetch_offered(&Package::good(NEW));
        assert_eq!(outcome, Outcome::Failed(Cause::UntrustedKey), "{text}");
        assert_eq!(tree(&bench.appstream()), before);
        assert_eq!(bench.entries(), [cache::CURRENT]);
    }
    // No trusted list at all: nothing can be trusted, so nothing is.
    let none = Bench::new("appstream-untrusted-none");
    fs::remove_file(
        none.base()
            .join("usr/share/pacman/keyrings/archlinux-trusted"),
    )
    .unwrap();
    assert_eq!(
        none.fetch_offered(&Package::good(NEW)),
        Outcome::Failed(Cause::Signature)
    );
    assert!(none.entries().is_empty());
}

#[test]
fn the_revoked_lists_are_every_revoked_file_of_the_keyrings_folder() {
    let bench = Bench::new("appstream-revoked-read");
    bench.revoke("archlinux-revoked", &format!("{SUBKEY}\n{PRIMARY}\n"));
    bench.revoke("other-revoked", "");
    // Not a revoked list: not read.
    bench.revoke("archlinux-trusted", "anything at all\n");
    let trust = trust_root(&bench.sandbox.root).unwrap();
    let revoked = read_revoked(&trust).unwrap();
    let mut found: Vec<&str> = revoked.iter().map(Fingerprint::as_str).collect();
    found.sort_unstable();
    assert_eq!(found, [PRIMARY, SUBKEY]);
}

/// The lines a real gpgv 2.4 printed for the real package, its signature
/// and pacman's keyring (`tests/fixtures/appstream/PROVENANCE.md`).
fn captured(name: &str) -> Vec<u8> {
    fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/appstream")
            .join(format!("gpgv-{name}.status")),
    )
    .unwrap()
}

#[test]
fn the_status_lines_of_a_real_gpgv_read_as_one_good_signature_or_none() {
    // Signed 2026-09-10; the signature does not expire.
    let now = 1_789_100_000;
    let good = captured("good");
    assert_eq!(
        parse_status(ExitKind::Code(0), &good, now),
        Some(SignedBy {
            signing: Fingerprint::parse("1519D5ABA65BF6FC2B73C7567A4E76095D8A52E4").unwrap(),
            primary: Fingerprint::parse("9D74DF6F91B7BDABD5815CA84AC5588F941C2A25").unwrap(),
        })
    );
    // Its exit code is part of the verdict.
    assert_eq!(parse_status(ExitKind::Code(2), &good, now), None);
    assert_eq!(parse_status(ExitKind::Signal(9), &good, now), None);
    for name in ["bad", "nokey"] {
        let lines = captured(name);
        for status in [ExitKind::Code(0), ExitKind::Code(1), ExitKind::Code(2)] {
            assert_eq!(parse_status(status, &lines, now), None, "{name}");
        }
    }
}

#[test]
fn the_status_whitelist_refuses_every_other_shape() {
    let now = 1_789_100_000;
    let good = String::from_utf8(captured("good")).unwrap();
    let validsig = "[GNUPG:] VALIDSIG 1519D5ABA65BF6FC2B73C7567A4E76095D8A52E4 2026-09-10 1789073876 0 4 0 1 10 00 9D74DF6F91B7BDABD5815CA84AC5588F941C2A25";
    let with_validsig = |line: &str| good.replace(validsig, line);
    let cases = [
        // An unknown line, anywhere.
        format!("[GNUPG:] PLAINTEXT 62 0\n{good}"),
        format!("{good}[GNUPG:] NOTATION_NAME x\n"),
        // A line without the prefix, a cut last line, nothing.
        format!("gpgv: Good signature\n{good}"),
        good.trim_end().to_string(),
        String::new(),
        // Two signatures.
        good.repeat(2),
        // NEWSIG with two arguments or a blank one; no NEWSIG.
        good.replace("[GNUPG:] NEWSIG\n", "[GNUPG:] NEWSIG a b\n"),
        good.replace("[GNUPG:] NEWSIG\n", "[GNUPG:] NEWSIG \n"),
        good.replace("[GNUPG:] NEWSIG\n", "[GNUPG:] NEWSIG a\tb\n"),
        good.replace("[GNUPG:] NEWSIG\n", ""),
        // A GOODSIG key id that is not the signing key's.
        good.replace("GOODSIG 7A4E76095D8A52E4", "GOODSIG 0123456789ABCDEF"),
        good.replace("GOODSIG 7A4E76095D8A52E4", "GOODSIG 5D8A52E4"),
        // The primary key missing or not a fingerprint.
        with_validsig(&validsig.replace(" 9D74DF6F91B7BDABD5815CA84AC5588F941C2A25", "")),
        with_validsig(&validsig.replace("9D74DF6F91B7BDABD5815CA84AC5588F941C2A25", "9D74")),
        // An expired signature, or an expiry that is no number.
        with_validsig(&validsig.replace("1789073876 0 4", "1789073876 1789000000 4")),
        with_validsig(&validsig.replace("1789073876 0 4", "1789073876 -1 4")),
    ];
    for stdout in cases {
        assert_eq!(
            parse_status(ExitKind::Code(0), stdout.as_bytes(), now),
            None,
            "{stdout}"
        );
    }
    // gpg 2.4's NEWSIG may carry the signer's user id, one word.
    let signer = good.replace(
        "[GNUPG:] NEWSIG\n",
        "[GNUPG:] NEWSIG packager@example.org\n",
    );
    assert!(parse_status(ExitKind::Code(0), signer.as_bytes(), now).is_some());
    // An expiry still to come is taken.
    let later = with_validsig(&validsig.replace("1789073876 0 4", "1789073876 1900000000 4"));
    assert!(parse_status(ExitKind::Code(0), later.as_bytes(), now).is_some());
}

/// gpgv that cannot be started (it is executable, its interpreter is not
/// there) never gives a signature, whatever the descriptors of the process:
/// `verify` answers `Signature`, not a good one, and the fetch refuses.
#[test]
fn a_gpgv_that_fails_to_start_is_a_signature_fault_never_a_good_one() {
    let bench = Bench::new("appstream-gpgv-fails-to-start");
    let gpgv = bench.base().join("usr/bin/gpgv");
    fs::remove_file(&gpgv).unwrap();
    crate::test_support::write_executable(&gpgv, "#!/nonexistent/interpreter\n".as_bytes(), 0o755);
    let data = b"package bytes";
    let trust = trust_root(&bench.sandbox.root);
    let verdict = verify::verify(
        &bench.gpgv,
        &Sealed::new("data", data).unwrap(),
        &Sealed::new("signature", Package::signature_of(data).as_bytes()).unwrap(),
        trust.as_ref().unwrap(),
        unix_now(),
    );
    assert_eq!(verdict, Err(verify::SignatureFault::Signature));
    // The same through the fetch: nothing reaches the cache.
    let package = Package::good(NEW);
    assert_eq!(
        bench.fetch_offered(&package),
        Outcome::Failed(Cause::Signature)
    );
}

#[test]
fn the_inputs_gpgv_reads_are_sealed() {
    let sealed = Sealed::new("test", b"package bytes").unwrap();
    assert!(sealed.is_sealed());
    let mut read = Vec::new();
    std::io::Read::read_to_end(&mut sealed.reader(), &mut read).unwrap();
    assert_eq!(read, b"package bytes");
    // Read twice from the start: the reader never moves a shared offset.
    let mut again = Vec::new();
    std::io::Read::read_to_end(&mut sealed.reader(), &mut again).unwrap();
    assert_eq!(again, read);
}

// ---------------------------------------------------------------------------
// The archive.

/// The good members with `change` applied.
fn changed(change: impl FnOnce(&mut Vec<Member>)) -> Package {
    let mut all = members(NEW);
    change(&mut all);
    Package::of(NEW, &all)
}

#[test]
fn a_path_outside_the_tree_refuses_the_archive() {
    for path in [
        "../x",
        "/etc/x",
        "usr/share/swcatalog/xml/../../x",
        "usr/share/swcatalog/xml/./extra.xml.gz",
        "usr//share/swcatalog/xml/x.xml.gz",
        "usr/share/swcatalog/xml/caf\u{e9}.xml.gz",
        "usr/share/swcatalog/xml/a b.xml.gz",
    ] {
        let bench = Bench::new("appstream-path");
        let package = changed(|all| all.push(file(path, b"x")));
        bench.refuses(&package, Cause::Archive);
    }
}

#[test]
fn a_link_device_or_fifo_refuses_the_archive() {
    let link_dir = "usr/share/swcatalog/xml/through";
    let cases = vec![
        // A symbolic link, then a file written through it.
        vec![
            raw(link_dir, b'2', b""),
            file(&format!("{link_dir}/extra.xml.gz"), b"x"),
        ],
        // A hard link to a file outside.
        vec![raw("usr/share/swcatalog/xml/core.xml.gz", b'1', b"")],
        // A character device, a block device, a fifo.
        vec![raw("usr/share/swcatalog/xml/core.xml.gz", b'3', b"")],
        vec![raw("usr/share/swcatalog/xml/core.xml.gz", b'4', b"")],
        vec![raw("usr/share/swcatalog/xml/core.xml.gz", b'6', b"")],
        // A folder written as a file, a file as a folder.
        vec![raw("usr/share/swcatalog/xml/core.xml.gz/", b'0', b"")],
        vec![raw("usr/share/swcatalog/xml/core.xml.gz", b'5', b"")],
        // A contiguous file, an old-style file: not the types read here.
        vec![raw("usr/share/swcatalog/xml/core.xml.gz", b'7', b"x")],
        vec![raw("usr/share/swcatalog/xml/core.xml.gz", 0, b"x")],
    ];
    for extra in cases {
        let bench = Bench::new("appstream-type");
        let package = changed(|all| all.extend(extra));
        bench.refuses(&package, Cause::Archive);
    }
}

#[test]
fn an_extension_header_refuses_the_archive() {
    for (kind, path) in [
        (b'x', "./PaxHeaders/extra.xml.gz"),
        (b'g', "pax_global_header"),
        (b'L', "././@LongLink"),
        (b'K', "././@LongLink"),
    ] {
        let bench = Bench::new("appstream-extension");
        let package = changed(|all| {
            all.insert(3, raw(path, kind, b"30 path=usr/share/swcatalog/x\n"));
        });
        bench.refuses(&package, Cause::Archive);
    }
}

#[test]
fn a_member_the_whitelist_does_not_name_refuses_the_archive() {
    for extra in [
        file("usr/bin/x", b"#!/bin/sh\n"),
        file(".INSTALL", b"post_install() { :; }\n"),
        folder("usr/lib/"),
        file("usr/share/swcatalog/xml/extra.xml", b"<components/>"),
        file("usr/share/swcatalog/yaml/extra.yml.gz", b"x"),
        file(&format!("{ICONS}/999x999/a.png"), b"x"),
        file(&format!("{ICONS}/64x64/a.svg"), b"x"),
        file(&format!("{ICONS}/64x64/.hidden.png"), b"x"),
        file("usr/share/swcatalog/icons/other-extra/64x64/a.png", b"x"),
        file(
            "usr/share/swcatalog/icons/archlinux-arch-Extra/64x64/a.png",
            b"x",
        ),
    ] {
        let bench = Bench::new("appstream-unknown");
        let package = changed(|all| all.push(extra));
        bench.refuses(&package, Cause::UnknownMember);
    }
}

#[test]
fn a_member_past_its_bound_refuses_the_archive() {
    for extra in [
        claiming(
            "usr/share/swcatalog/xml/core.xml.gz",
            extract::MAX_XML_BYTES + 1,
        ),
        claiming(&format!("{ICONS}/64x64/big.png"), 256 * 1024 + 1),
        claiming(".BUILDINFO", extract::MAX_INFO_BYTES + 1),
    ] {
        let bench = Bench::new("appstream-member-bound");
        let package = changed(|all| {
            all.retain(|member| member.path != extra.path);
            all.push(extra);
        });
        bench.refuses(&package, Cause::Bound);
    }
    // `.MTREE` and `.PKGINFO` first, as makepkg writes them.
    for (at, extra) in [
        (1, claiming(".MTREE", extract::MAX_MTREE_BYTES + 1)),
        (2, claiming(".PKGINFO", extract::MAX_INFO_BYTES + 1)),
    ] {
        let bench = Bench::new("appstream-info-bound");
        let package = changed(|all| all[at] = extra);
        bench.refuses(&package, Cause::Bound);
    }
}

#[test]
fn a_bomb_or_a_huge_window_refuses_before_its_bytes_are_kept() {
    // A small file that decodes past 64 MiB: zeros after the tar's end.
    let tar_bytes = tar(&members(NEW));
    let mut blocks = raw_blocks(&tar_bytes);
    let runs = (extract::MAX_UNPACKED_BYTES as usize).div_ceil(BLOCK_MAX) + 8;
    blocks.extend((0..runs).map(|_| Block::Run(0, BLOCK_MAX as u32)));
    let bomb = frame(WINDOW_1_MIB, &blocks);
    assert!(bomb.len() < 64 * 1024, "{}", bomb.len());
    let installed = installed_size(&members(NEW));
    Bench::new("appstream-bomb").refuses(&Package::from_bytes(NEW, bomb, installed), Cause::Bound);

    // A 2 GiB window: the decoder allocates nothing.
    let huge = frame(WINDOW_2_GIB, &raw_blocks(&tar_bytes));
    Bench::new("appstream-window")
        .refuses(&Package::from_bytes(NEW, huge, installed), Cause::Bound);

    // The same frame with a 1 MiB window is a good package.
    let small = frame(WINDOW_1_MIB, &raw_blocks(&tar_bytes));
    let bench = Bench::new("appstream-window-ok");
    assert_eq!(
        bench.fetch_offered(&Package::from_bytes(NEW, small, installed)),
        Outcome::Replaced
    );
}

#[test]
fn more_members_than_the_bound_refuses_the_archive() {
    let mut all = members(NEW);
    let room = extract::MAX_MEMBERS as usize + 1 - all.len();
    all.extend((0..room).map(|n| file(&format!("{ICONS}/64x64/i{n}.png"), b"")));
    let tar_bytes = tar(&all);
    let bytes = frame(WINDOW_1_MIB, &raw_blocks(&tar_bytes));
    let package = Package::from_bytes(NEW, bytes, installed_size(&all));
    Bench::new("appstream-members").refuses(&package, Cause::Bound);
}

#[test]
fn a_package_that_is_not_the_entry_s_refuses_the_archive() {
    let cases = [
        // Another version, another name, no `.PKGINFO`, two of it.
        changed(|all| all[2] = file(".PKGINFO", pkginfo_text(PACKAGE, OLD, &[]).as_bytes())),
        changed(|all| {
            all[2] = file(
                ".PKGINFO",
                pkginfo_text("archlinux-keyring", NEW, &[]).as_bytes(),
            );
        }),
        changed(|all| {
            all.remove(2);
        }),
        changed(|all| {
            let info = all[2].clone();
            all.push(info);
        }),
        // No catalog.
        changed(|all| all.retain(|member| member.path != XML)),
        // A name twice, a folder with bytes, a member cut short.
        changed(|all| all.push(file(PNG, b"again"))),
        changed(|all| all[3] = raw("usr/", b'5', b"data")),
        cut_short(),
    ];
    for package in &cases {
        Bench::new("appstream-not-entry").refuses(package, Cause::Archive);
    }
}

/// A last member whose header claims more bytes than the archive holds,
/// within `%ISIZE%`.
fn cut_short() -> Package {
    let mut all = members(NEW);
    all.push(claiming("usr/share/swcatalog/xml/core.xml.gz", 4096));
    Package::from_bytes(NEW, zstd(&tar(&all)), installed_size(&all) + 4096)
}

#[test]
fn bytes_after_the_archive_refuse_it() {
    let tar_bytes = tar(&members(NEW));
    let installed = installed_size(&members(NEW));
    let mut after_frame = zstd(&tar_bytes);
    after_frame.push(0);
    let mut second_frame = zstd(&tar_bytes);
    second_frame.extend(zstd(b"more"));
    let mut junk = tar_bytes.clone();
    junk.extend_from_slice(b"junk");
    let not_zstd = crate::test_support::db::gzip(&tar_bytes);
    for bytes in [after_frame, second_frame, zstd(&junk), not_zstd] {
        Bench::new("appstream-after")
            .refuses(&Package::from_bytes(NEW, bytes, installed), Cause::Archive);
    }
}

#[test]
fn a_failure_at_the_last_member_keeps_the_tree() {
    // The last icon makes the files more than `%ISIZE%`.
    let mut all = members(NEW);
    let installed = installed_size(&all);
    all.push(file(
        &format!("{ICONS}/64x64/last.png"),
        b"one byte too many",
    ));
    let package = Package::from_bytes(NEW, zstd(&tar(&all)), installed);
    Bench::new("appstream-isize").refuses(&package, Cause::Bound);

    // The staging folder cannot be written.
    let bench = Bench::new("appstream-io");
    assert_eq!(bench.fetch_offered(&Package::good(OLD)), Outcome::Replaced);
    let before = tree(&bench.appstream());
    fs::set_permissions(bench.appstream(), fs::Permissions::from_mode(0o500)).unwrap();
    let outcome = bench.fetch_offered(&Package::good(NEW));
    fs::set_permissions(bench.appstream(), fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(outcome, Outcome::Failed(Cause::Io));
    assert_eq!(tree(&bench.appstream()), before);
}

#[test]
fn what_a_killed_run_left_is_removed_without_following_its_links() {
    let bench = Bench::new("appstream-leftovers");
    assert_eq!(bench.fetch_offered(&Package::good(OLD)), Outcome::Replaced);
    let outside = bench.sandbox.scratch.path().join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("keep"), b"kept").unwrap();
    let left = bench.appstream().join("staging-0123456789abcdef");
    fs::create_dir_all(left.join("icons/deep")).unwrap();
    fs::write(left.join("icons/deep/file"), b"x").unwrap();
    std::os::unix::fs::symlink(&outside, left.join("xml")).unwrap();
    std::os::unix::fs::symlink(&outside, bench.appstream().join("staging-link")).unwrap();
    assert_eq!(bench.fetch_offered(&Package::good(NEW)), Outcome::Replaced);
    assert_eq!(bench.entries(), [cache::CURRENT, cache::PREVIOUS]);
    assert_eq!(fs::read(outside.join("keep")).unwrap(), b"kept");
}

// ---------------------------------------------------------------------------
// Which entry.

#[test]
fn the_first_repository_that_lists_it_decides_and_must_be_an_official_one() {
    let package = Package::good(NEW);
    // A repository of the user's before `extra`: nothing, never the next.
    let bench = Bench::new("appstream-source");
    bench.offer("mine", &[package.entry()]);
    bench.offer("extra", &[package.entry()]);
    let net = package.mirror();
    let pick = bench.pick(&dump(&["mine", "extra"]));
    assert!(matches!(pick, Pick::Source), "{pick:?}");
    let outcome = bench.fetch(
        pick,
        None,
        Some(&Net::Fixture(Arc::clone(&net))),
        &bench.gpgv,
    );
    assert_eq!(outcome, Outcome::Source);
    assert_eq!(net.calls(), 0);
    assert!(!bench.store().exists());

    // `extra` declared by a third-party file is not Arch's.
    let bench = Bench::new("appstream-third-party");
    bench.offer("extra", &[package.entry()]);
    let third_party = bench.base().join("etc/pacman.d/hyprnux-repos.d");
    fs::create_dir_all(&third_party).unwrap();
    fs::write(
        third_party.join("vendor.conf"),
        "[extra]\nServer = https://vendor.example.org/$repo\n",
    )
    .unwrap();
    assert!(matches!(bench.pick(&dump(&["extra"])), Pick::Source));
    // A third-party folder that cannot be trusted is not read as empty.
    fs::remove_file(third_party.join("vendor.conf")).unwrap();
    fs::set_permissions(&third_party, fs::Permissions::from_mode(0o777)).unwrap();
    assert!(matches!(bench.pick(&dump(&["extra"])), Pick::Source));

    // A repository pacman does not upgrade from is passed over; an edition's
    // repository is an official one.
    let bench = Bench::new("appstream-usage");
    bench.offer("mine", &[package.entry()]);
    bench.offer("hyprnux-core", &[package.entry()]);
    let order = conf_dump(&[
        ("mine", &["Search", "Install"][..]),
        ("hyprnux-core", &["All"][..]),
    ]);
    let candidate = found(bench.pick(&order));
    assert_eq!(candidate.repo.as_str(), "hyprnux-core");
    assert_eq!(candidate.version, NEW);
    assert_eq!(candidate.download_bytes, Some(package.bytes.len() as u64));
    assert_eq!(candidate.installed_bytes, Some(package.installed));
    assert_eq!(candidate.servers.len(), 1);

    // No repository lists it.
    let bench = Bench::new("appstream-absent");
    assert!(matches!(bench.pick(&dump(&["extra"])), Pick::Absent));
    let outcome = bench.fetch(Pick::Absent, None, None, &Exec::Refuse);
    assert_eq!(outcome, Outcome::Absent);
}

/// Only `extra` and our own repositories (editions' and `hyprnux-testing`)
/// may serve the package; a lookalike or a third-party name may not.
#[test]
fn only_extra_and_our_repositories_are_official() {
    for repo in [
        "extra",
        "hyprnux-core",
        "hyprnux-pro",
        "hyprnux-enterprise",
        "hyprnux-testing",
    ] {
        assert!(is_official(repo), "{repo}");
    }
    for repo in [
        "core",
        "extra-testing",
        "multilib",
        "hyprnux",
        "hyprnux-testing-mirror",
        "hyprnux-other",
        "mine",
        "vendor",
    ] {
        assert!(!is_official(repo), "{repo}");
    }
}

/// `hyprnux-testing`, where our packages are published until v1, serves
/// the package like an edition's repository: a tester gets the data; a
/// third-party repository listed before it still decides and fetches
/// nothing.
#[test]
fn hyprnux_testing_is_fetched_from_and_a_third_party_repository_is_not() {
    let package = Package::good(NEW);
    let bench = Bench::new("appstream-testing");
    bench.offer("hyprnux-testing", &[package.entry()]);
    bench.offer("hyprnux-core", &[package.entry()]);
    let candidate = found(bench.pick(&dump(&["hyprnux-testing", "hyprnux-core", "extra"])));
    assert_eq!(candidate.repo.as_str(), "hyprnux-testing");
    assert_eq!(candidate.version, NEW);

    // The same download, from it, through the mirror seam.
    let net = Arc::new(package.serving(FixtureNet::new(), "hyprnux-testing"));
    let pick = bench.pick(&dump(&["hyprnux-testing", "extra"]));
    let outcome = bench.fetch(
        pick,
        None,
        Some(&Net::Fixture(Arc::clone(&net))),
        &bench.gpgv,
    );
    assert_eq!(outcome, Outcome::Replaced);
    assert!(net.calls() >= 1);

    // A third-party repository before it: nothing, no call.
    let bench = Bench::new("appstream-testing-third-party");
    bench.offer("vendor", &[package.entry()]);
    bench.offer("hyprnux-testing", &[package.entry()]);
    let net = package.mirror();
    let pick = bench.pick(&dump(&["vendor", "hyprnux-testing", "extra"]));
    assert!(matches!(pick, Pick::Source), "{pick:?}");
    let outcome = bench.fetch(
        pick,
        None,
        Some(&Net::Fixture(Arc::clone(&net))),
        &bench.gpgv,
    );
    assert_eq!(outcome, Outcome::Source);
    assert_eq!(net.calls(), 0);
}

#[test]
fn an_entry_without_what_is_checked_fetches_nothing() {
    let package = Package::good(NEW);
    let signature = Package::signature_of(&package.bytes);
    let entries = [
        // Another compression, another name, another version.
        package.entry_with(&package.file().replace(".zst", ".xz"), &signature),
        package.entry_with(&package.file().replace("-any", "-x86_64"), &signature),
        package.entry_with(&package.file().replace(NEW, OLD), &signature),
        // No signature, one that is no OpenPGP packet.
        package.entry_text(
            &package
                .entry()
                .desc
                .replace(&format!("%PGPSIG%\n{signature}\n\n"), ""),
        ),
        package.entry_with(&package.file(), "aGVsbG8="),
        // No sha256.
        package.entry_text(&package.entry().desc.replace("%SHA256SUM%", "%MD5SUM%")),
    ];
    for entry in entries {
        let bench = Bench::new("appstream-entry");
        bench.offer("extra", &[entry]);
        let net = package.mirror();
        let pick = bench.pick(&dump(&["extra"]));
        assert!(matches!(pick, Pick::Unusable), "{pick:?}");
        let outcome = bench.fetch(
            pick,
            None,
            Some(&Net::Fixture(Arc::clone(&net))),
            &bench.gpgv,
        );
        assert_eq!(outcome, Outcome::Failed(Cause::Database));
        assert_eq!(net.calls(), 0);
    }
}

#[test]
fn the_update_check_fetches_it_after_the_index_with_the_installed_version() {
    let bench = Bench::new("appstream-check");
    let package = Package::good(NEW);
    bench.offer("extra", &[package.entry()]);
    let exec = FixtureExec::new()
        .answering(
            PACMAN_CONF_DUMP,
            FixtureAnswer::Output {
                status: ExitKind::Code(0),
                stdout: dump(&["extra"]).into_bytes(),
                stderr: Vec::new(),
            },
        )
        .answering(
            GPGV_VERIFY,
            FixtureAnswer::Output {
                status: ExitKind::Code(0),
                stdout: good_status().into_bytes(),
                stderr: Vec::new(),
            },
        )
        .into_exec();
    let backend = probe(
        bench.sandbox.root.clone(),
        Ok(bench.sandbox.runtime()),
        exec,
    )
    .unwrap();
    let net = Net::Fixture(package.mirror());
    let check = |cache: Option<&CacheDir>| match backend
        .check_once(Some(&net), &CancelToken::new(), cache)
        .unwrap()
    {
        CheckOutcome::Done(check) => check.appstream,
        other => panic!("{other:?}"),
    };
    // Not asked for.
    assert_eq!(check(None), None);
    assert!(!bench.store().exists());
    assert_eq!(check(Some(&bench.cache)), Some(Outcome::Replaced));
    assert_eq!(bench.manifest().version, NEW);
    // The installed package at that version: nothing to do.
    bench
        .sandbox
        .install(&TestPkg::local(PACKAGE, NEW, "AppStream data", None));
    assert_eq!(check(Some(&bench.cache)), Some(Outcome::SystemNewer));
}
