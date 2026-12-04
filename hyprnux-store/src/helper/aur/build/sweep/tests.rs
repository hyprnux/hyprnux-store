//! The sweep on a sandbox: the committed `fake-systemctl` as the stand-in
//! for systemctl, run folders made by the run folder's own code, real
//! `sleep` processes standing in for pasta, and a recording unmount.

use std::cell::RefCell;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::ExitStatusExt;
use std::path::PathBuf;
use std::process::{Child, Stdio};

use super::*;
use crate::helper::run_dir::RunBase;
use crate::ident::TransactionId;
use crate::test_support::Scratch;

thread_local! {
    /// What [`recording_unmount`] was asked to unmount, on this thread.
    static UNMOUNTED: RefCell<Vec<PathBuf>> = const { RefCell::new(Vec::new()) };
}

/// Records `path`; none is a mount point in the sandbox.
fn recording_unmount(path: &Path) -> rustix::io::Result<()> {
    UNMOUNTED.with(|unmounted| unmounted.borrow_mut().push(path.to_owned()));
    Err(Errno::INVAL)
}

fn build_id(hex: &str) -> BuildId {
    BuildId::new(hex.parse::<TransactionId>().unwrap()).unwrap()
}

const OWN: &str = "0123456789abcdef0123456789abcdef";
const LEFT: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const IN_USE: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

/// `/usr/bin/sleep 30`, standing in for a pasta.
fn sleeper() -> Child {
    #[allow(clippy::disallowed_methods)] // a test's own process, killed by the test
    std::process::Command::new("/usr/bin/sleep")
        .arg("30")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap()
}

fn write_mode(path: &Path, text: &str, mode: u32) {
    fs::write(path, text).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

#[test]
fn the_names_it_takes_are_exactly_a_builds() {
    let id = build_id(LEFT);
    for step in [
        Step::Init,
        Step::Build(NodeIndex::new(7).unwrap()),
        Step::Evaluate(NodeIndex::new(0).unwrap()),
    ] {
        assert_eq!(
            left_scope(&paths::scope(&id, step)),
            Some((id.clone(), step))
        );
    }
    for name in [
        format!("hyprnux-store-build-{LEFT}-build-8.scope"),
        format!("hyprnux-store-build-{LEFT}-build-01.scope"),
        format!("hyprnux-store-build-{LEFT}-init.service"),
        format!("hyprnux-store-build-{LEFT}-init.scope.d"),
        format!("hyprnux-store-build-{}-init.scope", LEFT.to_uppercase()),
        format!("hyprnux-store-build-{LEFT}a-init.scope"),
        format!("hyprnux-store-check-{LEFT}-0.service"),
        "session-2.scope".to_string(),
    ] {
        assert_eq!(left_scope(&name), None, "{name}");
    }
    assert!(is_holder("fetch.netns") && is_holder("optin-7.netns"));
    assert!(is_holder("fetch.userns") && is_holder("optin-7.userns"));
    for name in [
        "optin-8.netns",
        "optin-01.netns",
        "fetch.netns.x",
        "optin-8.userns",
        "fetch.userns.x",
        "fetch.mntns",
        "resolv.conf",
    ] {
        assert!(!is_holder(name), "{name}");
    }
    assert_eq!(record_pid("pasta-42"), Pid::from_raw(42));
    for name in ["pasta-042", "pasta-0", "pasta--1", "pasta-x", "pasta.42"] {
        assert_eq!(record_pid(name), None, "{name}");
    }
}

/// The sweep stops the scopes a killed helper left and nothing else, kills
/// the pasta it recorded only while its pid is still that process, and
/// removes the holders of a run folder no one holds; a second sweep with
/// nothing left says nothing.
#[test]
fn the_sweep_stops_what_a_killed_helper_left_and_nothing_else() {
    let scratch = Scratch::new("aur-sweep");
    let base = scratch.path().join("root");
    for dir in [base.clone(), base.join("run")] {
        fs::create_dir(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let euid = rustix::process::geteuid().as_raw();
    let root = HelperRoot::sandbox(&base, euid).unwrap();
    let systemctl = base.join("usr/bin/systemctl");
    fs::create_dir_all(systemctl.parent().unwrap()).unwrap();
    // A hard link, so no test holds the stand-in open for writing.
    crate::test_support::place_fixture(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fake-systemctl"),
        &systemctl,
    );
    let fake = base.join("fake");
    fs::create_dir(&fake).unwrap();
    fs::write(
        fake.join("scopes.list"),
        format!(
            "hyprnux-store-build-{LEFT}-build-0.scope loaded active running /usr/bin/systemd-nspawn --quiet\n\
             hyprnux-store-build-{LEFT}-init.scope loaded deactivating stop-sigterm /usr/bin/systemd-nspawn\n\
             hyprnux-store-build-{OWN}-init.scope loaded active running this build's\n\
             hyprnux-store-build-{LEFT}-build-8.scope loaded active running no such node\n\
             hyprnux-store-build-{LEFT}-build-01.scope loaded active running no such step\n\
             session-2.scope loaded active running Session 2 of User alice\n\
             \n\
             hyprnux-store-build-{LEFT}-init.scope loaded deactivating stop-sigterm listed twice\n"
        ),
    )
    .unwrap();

    let runs = RunBase::open(&root).unwrap();
    let own = build_id(OWN);
    let left = build_id(LEFT);
    let own_run = runs.create(own.transaction()).unwrap();
    let left_run = runs.create(left.transaction()).unwrap();
    let in_use_run = runs.create(build_id(IN_USE).transaction()).unwrap();
    let store = base.join("run/hyprnux-store");
    for run in [OWN, LEFT, IN_USE] {
        for holder in [
            "fetch.netns",
            "fetch.userns",
            "optin-1.netns",
            "optin-1.userns",
        ] {
            write_mode(&store.join(run).join(holder), "", 0o600);
        }
        write_mode(
            &store.join(run).join("resolv.conf"),
            "nameserver 9.9.9.9\n",
            0o644,
        );
    }
    // Not a holder's name: left.
    write_mode(&store.join(LEFT).join("optin-8.netns"), "", 0o600);
    // Not a run folder: left whatever it holds.
    fs::create_dir(store.join("notes")).unwrap();
    write_mode(&store.join("notes/fetch.netns"), "", 0o600);

    // The pasta a killed helper left, recorded as the build records it.
    let mut left_pasta = sleeper();
    record_pasta(left_run.dir(), left_pasta.id()).unwrap();
    // A record whose pid is now another process: its start time differs.
    let mut stranger = sleeper();
    write_mode(
        &store.join(LEFT).join(format!("pasta-{}", stranger.id())),
        "1\n",
        0o600,
    );
    // A record of a process that is gone.
    let mut gone = sleeper();
    let gone_pid = gone.id();
    gone.kill().unwrap();
    gone.wait().unwrap();
    write_mode(
        &store.join(LEFT).join(format!("pasta-{gone_pid}")),
        "1\n",
        0o600,
    );
    // This build's own record and the one in use: never read.
    let mut own_pasta = sleeper();
    record_pasta(own_run.dir(), own_pasta.id()).unwrap();
    drop(left_run);

    let exec = Exec::stand_in(&base);
    let said = sweep(&exec, &root, Some(&own), recording_unmount);

    let log = fs::read_to_string(fake.join("systemctl.log")).unwrap();
    assert_eq!(
        log.lines().collect::<Vec<_>>(),
        [
            "list-units --plain --no-legend --no-pager --type=scope -- hyprnux-store-build-\\* "
                .to_string(),
            format!("--no-ask-password stop -- hyprnux-store-build-{LEFT}-build-0.scope "),
            format!("--no-ask-password stop -- hyprnux-store-build-{LEFT}-init.scope "),
        ],
        "{said:#?}"
    );
    // The left pasta was killed; the stranger and this build's were not.
    assert_eq!(left_pasta.wait().unwrap().signal(), Some(libc::SIGKILL));
    assert!(stranger.try_wait().unwrap().is_none(), "{said:#?}");
    assert!(own_pasta.try_wait().unwrap().is_none(), "{said:#?}");
    for mut child in [stranger, own_pasta] {
        child.kill().unwrap();
        child.wait().unwrap();
    }
    // The left run folder: its holders unmounted then removed, its records
    // removed, nothing else touched.
    let mut unmounted = UNMOUNTED.with(|unmounted| unmounted.take());
    unmounted.sort();
    assert_eq!(
        unmounted,
        [
            store.join(LEFT).join("fetch.netns"),
            store.join(LEFT).join("fetch.userns"),
            store.join(LEFT).join("optin-1.netns"),
            store.join(LEFT).join("optin-1.userns"),
        ]
    );
    let mut kept: Vec<String> = fs::read_dir(store.join(LEFT))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    kept.sort();
    assert_eq!(kept, ["cache", "db", "optin-8.netns", "resolv.conf"]);
    // This build's folder, the folder in use and what is not a run folder:
    // untouched.
    for dir in [OWN, IN_USE] {
        for name in [
            "fetch.netns",
            "fetch.userns",
            "optin-1.netns",
            "optin-1.userns",
            "resolv.conf",
        ] {
            assert!(store.join(dir).join(name).exists(), "{dir}/{name}");
        }
    }
    assert!(store
        .join(OWN)
        .join(format!("pasta-{}", own_run_pid(&store)))
        .exists());
    assert!(store.join("notes/fetch.netns").exists());
    assert!(said.iter().any(|line| line.contains("in use")), "{said:#?}");

    // Nothing left: not one word, and only the listing ran.
    fs::write(fake.join("scopes.list"), "").unwrap();
    drop(in_use_run);
    for name in [
        "fetch.netns",
        "fetch.userns",
        "optin-1.netns",
        "optin-1.userns",
    ] {
        fs::remove_file(store.join(IN_USE).join(name)).unwrap();
    }
    assert_eq!(
        sweep(&exec, &root, Some(&own), recording_unmount),
        Vec::<String>::new()
    );
    assert_eq!(
        fs::read_to_string(fake.join("systemctl.log"))
            .unwrap()
            .lines()
            .count(),
        4
    );
    drop(own_run);
}

/// The pid of this build's own record, read back from its name.
fn own_run_pid(store: &Path) -> String {
    fs::read_dir(store.join(OWN))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .find_map(|name| name.strip_prefix(PASTA_RECORD).map(str::to_string))
        .unwrap()
}

/// A record names the process by its pid and start time, root 0600, and is
/// gone once forgotten.
#[test]
fn a_record_names_its_process_by_its_start_time() {
    let scratch = Scratch::new("aur-sweep-record");
    let dir = rustix::fs::open(
        scratch.path(),
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .unwrap();
    let mut child = sleeper();
    record_pasta(dir.as_fd(), child.id()).unwrap();
    let path = scratch.path().join(format!("pasta-{}", child.id()));
    let pid = Pid::from_raw(child.id() as i32).unwrap();
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        format!("{}\n", start_time(pid).unwrap())
    );
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o7777,
        0o600
    );
    // A second record of the same pid refuses: never replaced.
    assert!(record_pasta(dir.as_fd(), child.id()).is_err());
    forget_pasta(dir.as_fd(), child.id());
    assert!(!path.exists());
    child.kill().unwrap();
    child.wait().unwrap();
}

/// A verb that is not a build sweeps under the build lock, and only when no
/// build holds it; with no `aurbuild` folder (no build ever ran) it does
/// nothing at all.
#[test]
fn an_idle_sweep_waits_for_no_build_and_makes_nothing() {
    let scratch = Scratch::new("aur-sweep-idle");
    let base = scratch.path().join("root");
    for dir in [
        base.clone(),
        base.join("run"),
        base.join("var"),
        base.join("var/lib"),
    ] {
        fs::create_dir(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let euid = rustix::process::geteuid().as_raw();
    let root = HelperRoot::sandbox(&base, euid).unwrap();
    let exec = Exec::stand_in(&base);
    // No store folder: no lock, nothing made, nothing said (not even a
    // listing: the stand-in has no systemctl here).
    assert!(folders::idle_lock(&root).is_none());
    assert_eq!(
        sweep_idle(&exec, &root, recording_unmount),
        Vec::<String>::new()
    );
    assert!(!base.join("var/lib/hyprnux-store").exists());

    let aurbuild = base.join("var/lib/hyprnux-store/aurbuild");
    fs::create_dir_all(&aurbuild).unwrap();
    for dir in [base.join("var/lib/hyprnux-store"), aurbuild] {
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    }
    // A build holds the lock: the sweep says nothing and lists nothing.
    let build = folders::idle_lock(&root).unwrap();
    assert!(
        folders::idle_lock(&root).is_none(),
        "two holders of the lock"
    );
    assert_eq!(
        sweep_idle(&exec, &root, recording_unmount),
        Vec::<String>::new()
    );
    drop(build);
    // Free: it sweeps (here, the stand-in has no systemctl to list with,
    // which it says) and gives the lock back.
    let said = sweep_idle(&exec, &root, recording_unmount);
    assert!(
        said.iter()
            .any(|line| line.contains("listing the build scopes")),
        "{said:#?}"
    );
    assert!(folders::idle_lock(&root).is_some(), "the lock was kept");
}
