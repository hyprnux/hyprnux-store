//! The run folder's tests, in sandboxes under the tests' scratch folder.

use std::fs;
use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};

use super::*;
use crate::helper::protocol::{to_line, HelperMessage};
use crate::test_support::Scratch;

/// The variable the umask test's child reads (tests only).
const UMASK_VAR: &str = "HYPRNUX_STORE_TEST_UMASK";

/// A folder standing in for `/`, with `run/` in it, both 0755, read as
/// whoever runs the test.
struct Sandbox {
    scratch: Scratch,
    base: PathBuf,
    root: HelperRoot,
}

impl Sandbox {
    fn new(label: &str) -> Self {
        let scratch = Scratch::new(label);
        let base = scratch.path().join("root");
        for dir in [&base, &base.join("run")] {
            fs::create_dir(dir).unwrap();
            set_mode(dir, 0o755);
        }
        let euid = rustix::process::geteuid().as_raw();
        let root = HelperRoot::sandbox(&base, euid).unwrap();
        Self {
            scratch,
            base,
            root,
        }
    }

    fn store(&self) -> PathBuf {
        self.base.join("run/hyprnux-store")
    }

    /// A folder outside the run folders, with one file in it.
    fn outside(&self, name: &str) -> PathBuf {
        let dir = self.scratch.path().join(name);
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("keep.txt"), "keep").unwrap();
        dir
    }
}

fn set_mode(path: &Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

fn mode_of(path: &Path) -> u32 {
    fs::symlink_metadata(path).unwrap().mode() & 0o7777
}

fn id(byte: u8) -> TransactionId {
    id_from_bytes(&[byte; ID_BYTES]).unwrap()
}

/// [`RunBase::clean_ended`], again while a folder other than `in_use`
/// is skipped as in use: another test thread's child holds a copy of
/// its run lock from its fork to its exec. Bounded.
fn clean(base: &RunBase, in_use: &[TransactionId]) -> Cleaned {
    settle(|| base.clean_ended().unwrap(), in_use)
}

/// Runs `pass` until no folder but `in_use` is skipped as in use. The
/// folders every pass removed add up: a later pass no longer sees those
/// an earlier one removed. The skipped ones are the last pass's, which
/// saw every folder still there.
fn settle(mut pass: impl FnMut() -> Cleaned, in_use: &[TransactionId]) -> Cleaned {
    let mut removed = Vec::new();
    for _ in 0..200 {
        let cleaned = pass();
        removed.extend(cleaned.removed);
        let raced = cleaned.skipped.iter().any(|(name, skip)| {
            *skip == Skip::InUse && !in_use.iter().any(|id| id.as_str() == name)
        });
        if !raced {
            return Cleaned {
                removed,
                skipped: cleaned.skipped,
            };
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    panic!("a run folder stayed in use");
}

/// A folder another thread's child holds for an instant is cleaned on
/// the next pass, and what the first pass removed is still reported.
#[test]
fn a_raced_cleanup_reports_what_every_pass_removed() {
    let mut passes = [
        Cleaned {
            removed: vec![id(1).to_string()],
            skipped: vec![
                (id(2).to_string(), Skip::InUse),
                (id(3).to_string(), Skip::InUse),
            ],
        },
        Cleaned {
            removed: vec![id(2).to_string()],
            skipped: vec![(id(3).to_string(), Skip::InUse)],
        },
    ]
    .into_iter();
    let cleaned = settle(|| passes.next().unwrap(), &[id(3)]);
    assert_eq!(cleaned.removed, [id(1).to_string(), id(2).to_string()]);
    assert_eq!(cleaned.skipped, [(id(3).to_string(), Skip::InUse)]);
}

fn untrusted(error: Result<RunBase, RunDirError>) -> bool {
    matches!(error, Err(RunDirError::Dir(DirRefused::Untrusted(..))))
}

#[test]
fn an_id_is_sixteen_random_bytes_in_hex() {
    let (a, b) = (new_id().unwrap(), new_id().unwrap());
    assert_eq!(a.as_str().len(), 2 * ID_BYTES);
    assert!(is_run_name(a.as_str().as_bytes()));
    assert_ne!(a, b);
    assert_eq!(id(0xab).as_str(), "ab".repeat(ID_BYTES));
}

#[test]
fn the_fixture_id_is_never_drawn_nor_cleaned() {
    let bytes = [
        0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee,
        0xff,
    ];
    assert_eq!(id_from_bytes(&bytes), Err(RunDirError::ReservedId));
    assert!(!is_run_name(RESERVED_ID.as_bytes()));
    assert_eq!(RunDirError::ReservedId.refusal(), None);
}

#[test]
fn only_32_lowercase_hex_digits_are_a_run_folder_name() {
    assert!(is_run_name("0123456789abcdef0123456789abcdef".as_bytes()));
    for bad in [
        "0123456789ABCDEF0123456789ABCDEF",
        "0123456789abcdef0123456789abcde",
        "0123456789abcdef0123456789abcdef0",
        "0123456789abcdef0123456789abcdef.json",
        ".0123456789abcdef0123456789abcde",
        "keep-me",
        ".",
        "..",
        "",
    ] {
        assert!(!is_run_name(bad.as_bytes()), "{bad:?}");
    }
}

#[test]
fn a_mode_must_be_exact() {
    let here = Path::new("/run/hyprnux-store/x");
    assert_eq!(check_mode(0o040711, 0o711, here), Ok(()));
    for bad in [0o700, 0o755, 0o4711, 0o1711, 0o751] {
        assert_eq!(
            check_mode(0o040000 | bad, 0o711, here),
            Err(RunDirError::Mode(here.to_owned(), bad, 0o711)),
            "{bad:o}"
        );
    }
}

#[test]
fn the_chain_is_made_with_its_modes_and_its_result_file() {
    let sandbox = Sandbox::new("run-dir-chain");
    let base = RunBase::open(&sandbox.root).unwrap();
    let id = new_id().unwrap();
    let run = base.create(&id).unwrap();
    let folder = sandbox.store().join(id.as_str());
    assert_eq!(run.path(), folder);
    assert_eq!(run.id(), &id);
    assert_eq!(mode_of(&sandbox.store()), BASE_MODE);
    for dir in ["", "db", "db/sync", "cache"] {
        assert_eq!(mode_of(&folder.join(dir)), PRIVATE_MODE, "{dir:?}");
    }
    assert_eq!(
        fs::read_link(folder.join("db/local")).unwrap(),
        sandbox.base.join("var/lib/pacman/local")
    );
    // The descriptors are the folders' own.
    for (fd, dir) in [
        (run.dir(), ""),
        (run.db(), "db"),
        (run.sync(), "db/sync"),
        (run.cache(), "cache"),
    ] {
        let held = rustix::fs::fstat(fd).unwrap();
        assert_eq!(held.st_ino, fs::metadata(folder.join(dir)).unwrap().ino());
    }

    run.write_result(b"{\"status\":\"done\"}\n").unwrap();
    let result = sandbox.store().join(format!("{id}.json"));
    assert_eq!(fs::read(&result).unwrap(), b"{\"status\":\"done\"}\n");
    assert_eq!(mode_of(&result), RESULT_MODE);
    assert!(!sandbox.store().join(format!(".{id}.json.tmp")).exists());
    // Written once: a second result is refused, the first one kept.
    assert!(matches!(
        run.write_result(b"x"),
        Err(RunDirError::Exists(_))
    ));
    assert_eq!(fs::read(&result).unwrap(), b"{\"status\":\"done\"}\n");
}

#[test]
fn an_existing_run_folder_is_never_reused() {
    let sandbox = Sandbox::new("run-dir-exists");
    let base = RunBase::open(&sandbox.root).unwrap();
    let outside = sandbox.outside("outside");
    fs::create_dir(sandbox.store().join(id(1).as_str())).unwrap();
    symlink(&outside, sandbox.store().join(id(2).as_str())).unwrap();
    for which in [1, 2] {
        let got = base.create(&id(which));
        assert!(
            matches!(got, Err(RunDirError::Exists(_))),
            "{which}: {got:?}"
        );
    }
    assert!(outside.join("keep.txt").exists());
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 1);
}

#[test]
fn a_link_as_run_or_as_the_store_folder_is_refused() {
    let sandbox = Sandbox::new("run-dir-link-run");
    let outside = sandbox.outside("outside");
    set_mode(&outside, 0o755);
    fs::remove_dir(sandbox.base.join("run")).unwrap();
    symlink(&outside, sandbox.base.join("run")).unwrap();
    let got = RunBase::open(&sandbox.root);
    assert!(
        matches!(got, Err(RunDirError::Dir(DirRefused::Symlink(_)))),
        "{got:?}"
    );

    let sandbox = Sandbox::new("run-dir-link-store");
    let outside = sandbox.outside("outside");
    set_mode(&outside, 0o755);
    symlink(&outside, sandbox.store()).unwrap();
    let got = RunBase::open(&sandbox.root);
    assert!(
        matches!(got, Err(RunDirError::Dir(DirRefused::Symlink(_)))),
        "{got:?}"
    );
    assert!(!outside.join(id(1).as_str()).exists());
}

/// The result file's names: a link or a file already there refuses, and
/// what it pointed to is left as it was.
#[test]
fn a_result_name_already_taken_is_refused() {
    let sandbox = Sandbox::new("run-dir-result-taken");
    let base = RunBase::open(&sandbox.root).unwrap();
    let outside = sandbox.outside("outside");
    let target = outside.join("keep.txt");
    let run = base.create(&id(1)).unwrap();
    let temporary = sandbox.store().join(format!(".{}.json.tmp", id(1)));
    let result = sandbox.store().join(format!("{}.json", id(1)));

    // The temporary name: a link, then a plain file.
    symlink(&target, &temporary).unwrap();
    assert!(matches!(
        run.write_result(b"x"),
        Err(RunDirError::Exists(_))
    ));
    fs::remove_file(&temporary).unwrap();
    fs::write(&temporary, "old").unwrap();
    assert!(matches!(
        run.write_result(b"x"),
        Err(RunDirError::Exists(_))
    ));
    assert_eq!(fs::read_to_string(&temporary).unwrap(), "old");
    fs::remove_file(&temporary).unwrap();

    // The final name: a link is never replaced.
    symlink(&target, &result).unwrap();
    assert!(matches!(
        run.write_result(b"x"),
        Err(RunDirError::Exists(_))
    ));
    assert_eq!(fs::read_link(&result).unwrap(), target);
    assert!(!temporary.exists());
    assert_eq!(fs::read_to_string(&target).unwrap(), "keep");
}

#[test]
fn a_store_folder_with_a_wrong_mode_is_refused() {
    for (mode, writable) in [(0o775, true), (0o757, true), (0o700, false), (0o751, false)] {
        let sandbox = Sandbox::new("run-dir-store-mode");
        fs::create_dir(sandbox.store()).unwrap();
        set_mode(&sandbox.store(), mode);
        let got = RunBase::open(&sandbox.root);
        if writable {
            assert!(untrusted(got), "{mode:o}");
        } else {
            assert!(
                matches!(got, Err(RunDirError::Mode(_, m, BASE_MODE)) if m == mode),
                "{mode:o}: {got:?}"
            );
        }
    }
}

#[test]
fn a_writable_parent_is_refused() {
    let sandbox = Sandbox::new("run-dir-writable-run");
    set_mode(&sandbox.base.join("run"), 0o777);
    assert!(untrusted(RunBase::open(&sandbox.root)));
    assert!(!sandbox.store().exists());

    let sandbox = Sandbox::new("run-dir-writable-root");
    set_mode(&sandbox.base, 0o775);
    assert!(untrusted(RunBase::open(&sandbox.root)));
    assert!(!sandbox.store().exists());
}

#[test]
fn a_folder_refusal_is_unsafe_install_and_an_io_error_answers_nothing() {
    let line = |error: RunDirError| {
        let refusal = error.refusal().unwrap();
        String::from_utf8(to_line(&HelperMessage::Refused(refusal))).unwrap()
    };
    let here = PathBuf::from("/run/hyprnux-store");
    assert_eq!(
        line(RunDirError::Exists(here.clone())),
        "{\"t\":\"refused\",\"code\":\"unsafe_install\",\"detail\":{\"reason\":\"run_folder\"}}\n"
    );
    for error in [
        RunDirError::Mode(here.clone(), 0o700, 0o711),
        RunDirError::Group(here.clone(), 1, 0),
        RunDirError::Replaced(here.clone()),
        RunDirError::Locked(here.clone()),
        RunDirError::Dir(DirRefused::Symlink(here.clone())),
    ] {
        assert!(error.refusal().is_some(), "{error:?}");
    }
    for error in [
        RunDirError::Random(4),
        RunDirError::Io(here.clone(), 5),
        RunDirError::Dir(DirRefused::Io(here, 5)),
    ] {
        assert_eq!(error.refusal(), None, "{error:?}");
    }
}

#[test]
fn cleanup_removes_ended_run_folders_only() {
    let sandbox = Sandbox::new("run-dir-clean");
    let base = RunBase::open(&sandbox.root).unwrap();
    let store = sandbox.store();
    let outside = sandbox.outside("outside");
    let linked = sandbox.outside("linked");

    // pacman's local database, which every run folder's `db/local` links
    // to: cleanup must never reach it.
    let local = sandbox.base.join("var/lib/pacman/local");
    fs::create_dir_all(&local).unwrap();
    fs::write(local.join("keep"), "keep").unwrap();

    // Ended: its result written, then its run lock released. Inside, a
    // file, a folder and a link that leads outside.
    let ended = base.create(&id(1)).unwrap();
    assert_eq!(fs::read_link(ended.path().join("db/local")).unwrap(), local);
    let cache = store.join(id(1).as_str()).join("cache");
    fs::write(cache.join("vlc.pkg.tar.zst"), "pkg").unwrap();
    fs::create_dir(cache.join("download-x")).unwrap();
    fs::write(cache.join("download-x/part"), "part").unwrap();
    symlink(&outside, cache.join("download-x/escape")).unwrap();
    symlink(outside.join("keep.txt"), cache.join("file-link")).unwrap();
    ended.write_result(b"{}").unwrap();
    drop(ended);

    // Running: the helper holds its run lock.
    let running = base.create(&id(2)).unwrap();
    // Committing: the helper is gone, the commit runner holds the lock.
    drop(base.create(&id(3)).unwrap());
    let runner = fs::File::open(store.join(id(3).as_str())).unwrap();
    rustix::fs::flock(&runner, FlockOperation::NonBlockingLockShared).unwrap();

    // A link named like a run folder, a file so named, and foreign
    // names.
    symlink(&linked, store.join(id(4).as_str())).unwrap();
    fs::write(store.join(id(5).as_str()), "file").unwrap();
    for name in ["keep-me", RESERVED_ID, &"AB".repeat(ID_BYTES)] {
        fs::create_dir(store.join(name)).unwrap();
        fs::write(store.join(name).join("keep.txt"), "keep").unwrap();
    }
    // Temporary results a killed helper left, beside an ended folder, a
    // folder in use and a link named like a run folder.
    let temporary = |which: u8| store.join(temporary_name(&id(which)));
    for which in [1, 2, 4] {
        fs::write(temporary(which), "partial").unwrap();
    }

    let cleaned = clean(&base, &[id(2), id(3)]);
    assert_eq!(cleaned.removed, [id(1).to_string()]);
    let mut skipped = cleaned.skipped;
    skipped.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(
        skipped,
        [
            (id(2).to_string(), Skip::InUse),
            (id(3).to_string(), Skip::InUse),
            (id(4).to_string(), Skip::NotAFolder),
            (id(5).to_string(), Skip::NotAFolder),
        ]
    );
    assert!(!store.join(id(1).as_str()).exists());
    assert!(store.join(format!("{}.json", id(1))).exists());
    assert!(running.path().join("cache").is_dir());
    assert!(store.join(id(3).as_str()).join("cache").is_dir());
    assert_eq!(fs::read_link(store.join(id(4).as_str())).unwrap(), linked);
    assert!(linked.join("keep.txt").exists());
    assert!(outside.join("keep.txt").exists());
    for name in ["keep-me", RESERVED_ID, &"AB".repeat(ID_BYTES)] {
        assert!(store.join(name).join("keep.txt").exists(), "{name}");
    }
    assert!(!temporary(1).exists());
    assert!(temporary(2).exists());
    assert!(temporary(4).exists());
    assert_eq!(fs::read_to_string(local.join("keep")).unwrap(), "keep");

    // Once ended, the runner's folder goes too.
    drop(runner);
    drop(running);
    let cleaned = clean(&base, &[]);
    let mut removed = cleaned.removed;
    removed.sort();
    assert_eq!(removed, [id(2).to_string(), id(3).to_string()]);
    assert!(!temporary(2).exists());
    assert!(temporary(4).exists());
    assert_eq!(fs::read_to_string(local.join("keep")).unwrap(), "keep");
}

/// A temporary result that is a link goes as a link: what it leads to
/// stays.
#[test]
fn cleanup_unlinks_a_temporary_result_link_itself() {
    let sandbox = Sandbox::new("run-dir-clean-temporary-link");
    let base = RunBase::open(&sandbox.root).unwrap();
    let outside = sandbox.outside("outside");
    drop(base.create(&id(1)).unwrap());
    let temporary = sandbox.store().join(temporary_name(&id(1)));
    symlink(outside.join("keep.txt"), &temporary).unwrap();
    assert_eq!(clean(&base, &[]).removed, [id(1).to_string()]);
    assert!(fs::symlink_metadata(&temporary).is_err());
    assert_eq!(
        fs::read_to_string(outside.join("keep.txt")).unwrap(),
        "keep"
    );
}

/// Cleanup goes by the descriptor it opened: once `hyprnux-store` is moved
/// and a link put in its place, nothing is removed through the link.
#[test]
fn cleanup_goes_by_descriptor_never_by_path() {
    let sandbox = Sandbox::new("run-dir-clean-by-descriptor");
    let base = RunBase::open(&sandbox.root).unwrap();
    drop(base.create(&id(1)).unwrap());
    let store = sandbox.store();
    fs::write(store.join(temporary_name(&id(1))), "partial").unwrap();
    let moved = sandbox.base.join("run/moved");
    fs::rename(&store, &moved).unwrap();
    let decoy = sandbox.outside("decoy");
    fs::create_dir(decoy.join(id(1).as_str())).unwrap();
    fs::write(decoy.join(temporary_name(&id(1))), "decoy").unwrap();
    symlink(&decoy, &store).unwrap();

    assert_eq!(clean(&base, &[]).removed, [id(1).to_string()]);
    assert!(!moved.join(id(1).as_str()).exists());
    assert!(!moved.join(temporary_name(&id(1))).exists());
    assert!(decoy.join(id(1).as_str()).is_dir());
    assert_eq!(
        fs::read_to_string(decoy.join(temporary_name(&id(1)))).unwrap(),
        "decoy"
    );
}

#[test]
fn cleanup_leaves_a_folder_deeper_than_its_bound() {
    let sandbox = Sandbox::new("run-dir-clean-deep");
    let base = RunBase::open(&sandbox.root).unwrap();
    let run = base.create(&id(1)).unwrap();
    let deep =
        (0..CLEAN_DEPTH_MAX).fold(run.path().join("cache"), |dir, i| dir.join(i.to_string()));
    fs::create_dir_all(&deep).unwrap();
    drop(run);
    let cleaned = clean(&base, &[]);
    assert_eq!(cleaned.skipped, [(id(1).to_string(), Skip::TooDeep)]);
    assert!(cleaned.removed.is_empty());
}

/// Run alone in a child process with the umask the parent test chose:
/// the modes hold whatever it is. Does nothing in the parent's run.
#[test]
fn umask_child() {
    let Some(mask) = std::env::var_os(UMASK_VAR) else {
        return;
    };
    let mask = u32::from_str_radix(mask.to_str().unwrap(), 8).unwrap();
    rustix::process::umask(Mode::from_raw_mode(mask));
    let sandbox = Sandbox::new(&format!("run-dir-umask-{mask:03o}"));
    let base = RunBase::open(&sandbox.root).unwrap();
    let run = base.create(&id(1)).unwrap();
    run.write_result(b"{}").unwrap();
    assert_eq!(mode_of(&sandbox.store()), BASE_MODE);
    for dir in ["", "db", "db/sync", "cache"] {
        assert_eq!(mode_of(&run.path().join(dir)), PRIVATE_MODE, "{dir:?}");
    }
    assert_eq!(
        mode_of(&sandbox.store().join(format!("{}.json", id(1)))),
        RESULT_MODE
    );
}

#[test]
fn the_modes_hold_under_umask_000_and_077() {
    for mask in ["000", "077"] {
        // This test binary again, running only the child above.
        #[allow(clippy::disallowed_methods)]
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "helper::run_dir::tests::umask_child",
                "--test-threads=1",
            ])
            .env(UMASK_VAR, mask)
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "umask {mask}: {stdout}{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

/// The packaged build: everything the helper makes or cleans belongs to
/// root.
#[cfg(not(debug_assertions))]
#[test]
fn a_release_run_folder_belongs_to_root() {
    let root = HelperRoot::system();
    assert_eq!((root.owner(), root.group()), (0, 0));
    assert_eq!(root.base(), Path::new("/"));
    assert_eq!(RUN, "/run");
}

/// A folder that cannot be listed is skipped with its own error code.
#[test]
fn an_unreadable_folder_keeps_its_error_code() {
    let sandbox = Sandbox::new("run-dir-clean-errno");
    let file = sandbox.base.join("file");
    fs::write(&file, "").unwrap();
    let fd = rustix::fs::open(&file, OFlags::RDONLY | OFlags::CLOEXEC, Mode::empty()).unwrap();
    assert_eq!(names(fd.as_fd()), Err(Errno::NOTDIR));
    assert_eq!(empty(&fd, 0), Err(Skip::Io(Errno::NOTDIR.raw_os_error())));
}

/// The helper's own folder goes whole when its transaction ends before the
/// commit: what pacman left in it, the `db/local` link itself (never what
/// it leads to), and `<id>` itself; nothing beside it.
#[test]
fn a_run_folder_removes_itself_and_nothing_it_links_to() {
    let sandbox = Sandbox::new("run-dir-remove");
    let local = sandbox.base.join("var/lib/pacman/local");
    fs::create_dir_all(&local).unwrap();
    fs::write(local.join("ALPM_DB_VERSION"), "9\n").unwrap();
    let outside = sandbox.outside("outside");
    let base = RunBase::open(&sandbox.root).unwrap();
    let other = base.create(&id(1)).unwrap();
    let run = base.create(&id(2)).unwrap();
    let folder = run.path().to_owned();
    fs::write(folder.join("db/sync/core.db"), b"db").unwrap();
    fs::create_dir(folder.join("db/sync/download-x")).unwrap();
    symlink(&outside, folder.join("cache/link")).unwrap();
    run.remove().unwrap();
    assert!(!folder.exists());
    assert!(other.path().join("db/sync").is_dir());
    assert_eq!(fs::read(local.join("ALPM_DB_VERSION")).unwrap(), b"9\n");
    assert_eq!(fs::read(outside.join("keep.txt")).unwrap(), b"keep");
}

/// A name that no longer leads to the folder held is left alone.
#[test]
fn a_run_folder_replaced_under_its_name_is_not_removed() {
    let sandbox = Sandbox::new("run-dir-remove-moved");
    let base = RunBase::open(&sandbox.root).unwrap();
    let run = base.create(&id(3)).unwrap();
    let folder = run.path().to_owned();
    let moved = sandbox.store().join("moved");
    fs::rename(&folder, &moved).unwrap();
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("keep.txt"), "keep").unwrap();
    assert!(matches!(run.remove(), Err(RunDirError::Replaced(_))));
    assert_eq!(fs::read(folder.join("keep.txt")).unwrap(), b"keep");
}

/// After a unit, the helper's run lock made exclusive on its own
/// descriptor waits for the runner's shared lock to go (the runner
/// releases only once the helper said it waits); no runner gets in while
/// it is held, and made shared again a runner gets in once more.
#[test]
fn the_helper_waits_for_the_runner_to_let_go() {
    let sandbox = Sandbox::new("run-dir-wait");
    let base = RunBase::open(&sandbox.root).unwrap();
    let run = base.create(&id(4)).unwrap();
    let runner = base.reopen_run(&id(4)).unwrap();
    let (waiting, release) = std::sync::mpsc::channel();
    // The runner goes once the helper said it waits, or when it returned
    // without a word.
    let releaser = std::thread::spawn(move || {
        let said = release.recv().is_ok();
        drop(runner);
        said
    });
    run.wait_for_runner(move || waiting.send(()).unwrap())
        .unwrap();
    assert!(releaser.join().unwrap(), "the runner held the folder");
    assert!(matches!(
        base.reopen_run(&id(4)),
        Err(RunDirError::Locked(_))
    ));
    run.share_again().unwrap();
    drop(base.reopen_run(&id(4)).unwrap());
    run.wait_for_runner(|| {}).unwrap();
    let folder = run.path().to_owned();
    run.remove().unwrap();
    assert!(!folder.exists());
}

/// A folder no longer at its name once the lock is held (cleanup took it
/// in the upgrade's gap, or it was replaced) is the helper's no more:
/// nothing in it or under its name is removed.
#[test]
fn a_run_folder_gone_after_its_unit_is_left_alone() {
    let sandbox = Sandbox::new("run-dir-wait-moved");
    let base = RunBase::open(&sandbox.root).unwrap();
    let run = base.create(&id(5)).unwrap();
    let folder = run.path().to_owned();
    fs::write(folder.join("cache/kept"), "kept").unwrap();
    let moved = sandbox.store().join("moved");
    fs::rename(&folder, &moved).unwrap();
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("keep.txt"), "keep").unwrap();
    assert!(matches!(
        run.wait_for_runner(|| {}),
        Err(RunDirError::Replaced(_))
    ));
    run.remove().unwrap();
    assert_eq!(fs::read(moved.join("cache/kept")).unwrap(), b"kept");
    assert_eq!(fs::read(folder.join("keep.txt")).unwrap(), b"keep");

    let run = base.create(&id(6)).unwrap();
    run.wait_for_runner(|| {}).unwrap();
    let folder = run.path().to_owned();
    fs::rename(&folder, sandbox.store().join("moved-6")).unwrap();
    assert!(matches!(run.share_again(), Err(RunDirError::Replaced(_))));
    run.remove().unwrap();
    assert!(sandbox.store().join("moved-6/cache").is_dir());
}
