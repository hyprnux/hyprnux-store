//! The step files' test bench: a sandbox with the build account, one
//! recipe node, and [`with_host`], which runs B1 and B2 for real on it with
//! scripted containers and checks, hands the host to the test, then runs
//! B13 and checks that nothing of the build is left.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::Path;

use sha2::{Digest, Sha256};

use super::*;
use crate::helper::aur::build::checks::fake::FakeChecks;
use crate::helper::aur::build::runner::fake::FakeContainers;
use crate::helper::aur::request::RecipeFile;
use crate::helper::signals::Signals;
use crate::ident::Sha256Hex;
use crate::test_support::Scratch;

pub const PASSWD: &str = "root:x:0:0::/root:/bin/bash\n\
                      hyprnux-aurbuild:x:961:961:Hyprnux Store community builds:/:/usr/bin/nologin\n\
                      hyprnux-aurnet:x:960:960:Hyprnux Store community builds network:/:/usr/bin/nologin\n";
pub const GROUP: &str = "root:x:0:root\nhyprnux-aurbuild:x:961:\nhyprnux-aurnet:x:960:\n";

pub const PKGBUILD: &[u8] = b"pkgname=foo\n";
pub const SRCINFO: &[u8] = b"pkgbase = foo\n";

pub fn node() -> BuildNode {
    BuildNode {
        base: "foo".parse().unwrap(),
        aur_deps: vec![],
        network: false,
        ignore_arch: false,
        files: [("PKGBUILD", PKGBUILD), (".SRCINFO", SRCINFO)]
            .map(|(name, bytes)| RecipeFile {
                name: name.parse().unwrap(),
                size: bytes.len() as u64,
                sha256: Sha256Hex::from_bytes(Sha256::digest(bytes).into()),
            })
            .into(),
    }
}

/// A sandbox with `/run`, `/var/cache`, `/var/lib` and, when `account`,
/// the build account in `/etc`.
pub fn sandbox(label: &str, account: bool) -> (Scratch, HelperRoot) {
    let scratch = Scratch::new(label);
    for dir in ["run", "var/cache", "var/lib", "etc"] {
        fs::create_dir_all(scratch.path().join(dir)).unwrap();
    }
    let etc = scratch.path().join("etc");
    let (passwd, group) = if account {
        (PASSWD, GROUP)
    } else {
        ("root:x:0:0::/root:/bin/bash\n", "root:x:0:root\n")
    };
    fs::write(etc.join("passwd"), passwd).unwrap();
    fs::write(etc.join("group"), group).unwrap();
    for name in ["passwd", "group"] {
        fs::set_permissions(etc.join(name), fs::Permissions::from_mode(0o644)).unwrap();
    }
    let euid = rustix::process::geteuid().as_raw();
    let root = HelperRoot::sandbox(scratch.path(), euid).unwrap();
    (scratch, root)
}

pub fn plenty(_: BorrowedFd<'_>, _: &Path) -> Result<u64, FolderError> {
    Ok(folders::SPACE_MIN)
}

pub fn limits() -> Limits {
    Limits::compute(16 << 30, 8).unwrap()
}

/// The steps' seams: `free` for B2, scripted containers, fake checks.
pub fn seams(free: Free, containers: FakeContainers) -> Seams<'static> {
    seams_with(free, containers, FakeChecks::default())
}

pub fn seams_with(free: Free, containers: FakeContainers, checks: FakeChecks) -> Seams<'static> {
    Seams {
        free,
        limits: limits(),
        containers: Box::new(containers),
        checks: Box::new(checks),
    }
}

pub fn recipe() -> Vec<u8> {
    [PKGBUILD, SRCINFO].concat()
}

/// The entries of `dir` under the sandbox, none when it does not exist.
pub fn entries(scratch: &Scratch, dir: &str) -> Vec<String> {
    match fs::read_dir(scratch.path().join(dir)) {
        Ok(read) => {
            let mut names: Vec<String> = read
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .collect();
            names.sort();
            names
        }
        Err(_) => vec![],
    }
}

/// Nothing of a build is left: no work, tree, output or run folder.
pub fn nothing_left(scratch: &Scratch) {
    for dir in [
        "var/cache/hyprnux-store/build",
        "var/cache/hyprnux-store/built",
        "var/lib/hyprnux-store/aurbuild/trees",
        "run/hyprnux-store",
    ] {
        assert_eq!(entries(scratch, dir), Vec::<String>::new(), "{dir}");
    }
}

/// The uid a bench build is for.
pub const CALLER: u32 = 1000;

/// The lines the host sent.
pub fn sent_lines(out: &[u8]) -> Vec<AurHelperMessage> {
    out.split(|&byte| byte == b'\n')
        .filter(|line| !line.is_empty())
        .map(|line| wire::parse::<AurHelperMessage>(line).unwrap())
        .collect()
}

/// Runs `test` on a host of `nodes` (the recipe bytes of [`recipe`] for
/// each) past B1 and B2 on a new sandbox, with `containers` and `checks`;
/// the app's end stays open and writes `app` after the recipes. Then B13
/// (`end(false)`), and nothing of the build may be left. Returns what
/// `test` returned and every line the host sent.
pub fn with_host<T>(
    label: &str,
    nodes: &[BuildNode],
    app: &[u8],
    containers: FakeContainers,
    checks: FakeChecks,
    test: impl FnOnce(&mut RealHost<'_, UnixStream, Vec<u8>>) -> T,
) -> (T, Vec<AurHelperMessage>) {
    let recipes = vec![recipe(); nodes.len()];
    with_host_recipes(label, nodes, &recipes, app, containers, checks, test)
}

/// [`with_host`], each node's recipe bytes the matching item of `recipes`
/// (its files' bytes in their order) instead of [`recipe`].
pub fn with_host_recipes<T>(
    label: &str,
    nodes: &[BuildNode],
    recipes: &[Vec<u8>],
    app: &[u8],
    containers: FakeContainers,
    checks: FakeChecks,
    test: impl FnOnce(&mut RealHost<'_, UnixStream, Vec<u8>>) -> T,
) -> (T, Vec<AurHelperMessage>) {
    assert_eq!(recipes.len(), nodes.len(), "one recipe per node");
    let (scratch, root) = sandbox(label, true);
    let (ours, mut theirs) = UnixStream::pair().unwrap();
    for bytes in recipes {
        theirs.write_all(bytes).unwrap();
    }
    theirs.write_all(app).unwrap();
    let (signals, _feed) = Signals::by_hand().unwrap();
    let mut lines = LineReader::new(ours);
    let mut out = Vec::new();
    let id = BuildId::new("0123456789abcdef0123456789abcdef".parse().unwrap()).unwrap();
    let got = {
        let mut host = RealHost::new(
            &mut lines,
            &mut out,
            signals.fd(),
            &root,
            &Exec::Refuse,
            id,
            nodes,
            CALLER,
            seams_with(plenty, containers, checks),
        );
        host.recipes().unwrap();
        host.folders().unwrap();
        let got = test(&mut host);
        host.end(false);
        got
    };
    nothing_left(&scratch);
    drop(theirs);
    (got, sent_lines(&out))
}
