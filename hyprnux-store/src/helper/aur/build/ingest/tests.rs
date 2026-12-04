use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;

use super::*;
use crate::helper::aur::request::RecipeFile;
use crate::helper::root::DIR_FLAGS;
use crate::test_support::Scratch;

fn sum(bytes: &[u8]) -> Sha256Hex {
    Sha256Hex::from_bytes(Sha256::digest(bytes).into())
}

fn node(base: &str, files: &[(&str, &[u8])]) -> BuildNode {
    BuildNode {
        base: base.parse().unwrap(),
        aur_deps: vec![],
        network: false,
        ignore_arch: false,
        files: files
            .iter()
            .map(|(name, bytes)| RecipeFile {
                name: name.parse().unwrap(),
                size: bytes.len() as u64,
                sha256: sum(bytes),
            })
            .collect(),
    }
}

fn owner() -> u32 {
    rustix::process::geteuid().as_raw()
}

/// `read_recipes` on `sent`, the app's end then closed.
fn read_on(
    nodes: &[BuildNode],
    sent: &[u8],
) -> (Result<Vec<Recipe>, Stop>, LineReader<UnixStream>) {
    let (ours, mut theirs) = UnixStream::pair().unwrap();
    theirs.write_all(sent).unwrap();
    theirs.shutdown(std::net::Shutdown::Write).unwrap();
    let mut lines = LineReader::new(ours);
    (read_recipes(&mut lines, None, nodes, BYTE_WAIT), lines)
}

fn write_in(scratch: &Scratch, nodes: &[BuildNode], recipes: &[Recipe]) -> Result<(), Stop> {
    let work = rustix::fs::open(scratch.path(), DIR_FLAGS, Mode::empty()).unwrap();
    write_recipes(work.as_fd(), scratch.path(), owner(), nodes, recipes)
}

fn two_nodes() -> [BuildNode; 2] {
    [
        node(
            "foo",
            &[
                ("PKGBUILD", b"pkgname=foo\n"),
                (".SRCINFO", b"pkgbase = foo\n"),
            ],
        ),
        node(
            "libfoo",
            &[("PKGBUILD", b"pkgname=libfoo\n"), (".SRCINFO", b"")],
        ),
    ]
}

#[test]
fn every_node_s_files_are_read_then_land_root_0644_in_0755_folders() {
    let nodes = two_nodes();
    let mut sent = b"pkgname=foo\npkgbase = foo\npkgname=libfoo\n".to_vec();
    sent.extend(b"{\"t\":\"confirm\"}\n");
    let (got, mut lines) = read_on(&nodes, &sent);
    let recipes = got.unwrap();
    // The next line is left for the reader.
    assert_eq!(
        lines
            .next_line(Instant::now() + Duration::from_secs(5))
            .unwrap(),
        b"{\"t\":\"confirm\"}"
    );
    let scratch = Scratch::new("aur-ingest");
    write_in(&scratch, &nodes, &recipes).unwrap();
    let recipe = scratch.path().join("recipe");
    assert_eq!(
        fs::read(recipe.join("0/PKGBUILD")).unwrap(),
        b"pkgname=foo\n"
    );
    assert_eq!(
        fs::read(recipe.join("0/.SRCINFO")).unwrap(),
        b"pkgbase = foo\n"
    );
    assert_eq!(
        fs::read(recipe.join("1/PKGBUILD")).unwrap(),
        b"pkgname=libfoo\n"
    );
    assert_eq!(fs::read(recipe.join("1/.SRCINFO")).unwrap(), b"");
    for (path, mode) in [
        ("", 0o755),
        ("0", 0o755),
        ("1", 0o755),
        ("0/PKGBUILD", 0o644),
    ] {
        let got = fs::metadata(recipe.join(path))
            .unwrap()
            .permissions()
            .mode()
            & 0o7777;
        assert_eq!(got, mode, "{path}");
    }
}

#[test]
fn bytes_that_are_not_the_sum_refuse_recipe_changed() {
    let nodes = [node("foo", &[("PKGBUILD", b"aaaa"), (".SRCINFO", b"bb")])];
    let (got, _) = read_on(&nodes, b"aaabbb");
    assert_eq!(got, Err(Stop::check(AurReason::RecipeChanged)));
}

#[test]
fn short_bytes_refuse_recipe_changed() {
    let nodes = [node("foo", &[("PKGBUILD", b"aaaa"), (".SRCINFO", b"bb")])];
    let (got, _) = read_on(&nodes, b"aaaab");
    assert_eq!(got, Err(Stop::check(AurReason::RecipeChanged)));
}

#[test]
fn no_byte_in_time_refuses_timeout() {
    let nodes = [node("foo", &[("PKGBUILD", b"aaaa"), (".SRCINFO", b"bb")])];
    let (ours, mut theirs) = UnixStream::pair().unwrap();
    theirs.write_all(b"aa").unwrap();
    let mut lines = LineReader::new(ours);
    assert_eq!(
        read_recipes(&mut lines, None, &nodes, Duration::from_millis(50)),
        Err(Stop::refused(AurRefusalCode::Timeout, None))
    );
}

/// The wait is 60 s for each next byte, not for the whole recipe: an app
/// that keeps sending, however slowly, is read to the end (here with a
/// 1 s wait and a byte every 400 ms).
#[test]
fn the_wait_is_for_each_next_byte() {
    assert_eq!(BYTE_WAIT, Duration::from_secs(60));
    let nodes = [node("foo", &[("PKGBUILD", b"abcde")])];
    let (ours, mut theirs) = UnixStream::pair().unwrap();
    let writer = std::thread::spawn(move || {
        for byte in b"abcde" {
            std::thread::sleep(Duration::from_millis(400));
            theirs.write_all(&[*byte]).unwrap();
        }
        theirs
    });
    let mut lines = LineReader::new(ours);
    let got = read_recipes(&mut lines, None, &nodes, Duration::from_secs(1));
    drop(writer.join().unwrap());
    assert_eq!(got, Ok(vec![vec![b"abcde".to_vec()]]));
}

#[test]
fn a_signal_cancels_the_wait_for_bytes() {
    let nodes = [node("foo", &[("PKGBUILD", b"aaaa"), (".SRCINFO", b"bb")])];
    let (ours, _theirs) = UnixStream::pair().unwrap();
    let mut lines = LineReader::new(ours);
    let (watch, mut signal) = UnixStream::pair().unwrap();
    signal.write_all(b"x").unwrap();
    assert_eq!(
        read_recipes(&mut lines, Some(watch.as_fd()), &nodes, BYTE_WAIT),
        Err(Stop::Cancelled)
    );
}

#[test]
fn bytes_changed_after_the_read_are_refused_as_they_are_written() {
    let nodes = [node("foo", &[("PKGBUILD", b"aaaa"), (".SRCINFO", b"bb")])];
    let scratch = Scratch::new("aur-ingest-rewrite");
    let recipes = vec![vec![b"aaab".to_vec(), b"bb".to_vec()]];
    assert_eq!(
        write_in(&scratch, &nodes, &recipes),
        Err(Stop::check(AurReason::RecipeChanged))
    );
    let scratch = Scratch::new("aur-ingest-count");
    assert!(matches!(
        write_in(&scratch, &nodes, &[]),
        Err(Stop::Internal(_))
    ));
}

#[test]
fn a_folder_already_there_or_a_link_is_never_written_through() {
    let nodes = [node("foo", &[("PKGBUILD", b"aaaa"), (".SRCINFO", b"bb")])];
    let recipes = vec![vec![b"aaaa".to_vec(), b"bb".to_vec()]];
    let scratch = Scratch::new("aur-ingest-exists");
    fs::create_dir(scratch.path().join("recipe")).unwrap();
    assert!(matches!(
        write_in(&scratch, &nodes, &recipes),
        Err(Stop::Internal(_))
    ));

    let scratch = Scratch::new("aur-ingest-link");
    let target = scratch.path().join("target");
    fs::create_dir(&target).unwrap();
    std::os::unix::fs::symlink(&target, scratch.path().join("recipe")).unwrap();
    assert!(matches!(
        write_in(&scratch, &nodes, &recipes),
        Err(Stop::Internal(_))
    ));
    assert_eq!(fs::read_dir(&target).unwrap().count(), 0);
}
