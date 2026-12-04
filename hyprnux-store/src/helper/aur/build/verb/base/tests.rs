//! B4 on the stand-in `pacman` (`tests/fixtures/fake-pacman`, its base
//! stages), past B1 and B2 for real, with `Init` scripted
//! ([`FakeContainers`]). The runner refuses any program it has no stand-in
//! for, and the fake runner any step it was not scripted.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};

use super::super::shared::Base;
use super::super::testing::*;
use super::super::*;
use super::namespace::{dev_null_is_regular, left_in, mount_under};
use super::{check_base_plan, read_stamp, Stamp, BASE_DB_DIR, STAMP_NAME};
use crate::backend::pacman::argv::{HelperBaseDb, BASE_DB, BASE_TREE};
use crate::backend::pacman::questions::{parse_root_plan, Exit};
use crate::helper::aur::build::container::{self, SignedStep};
use crate::helper::aur::build::paths;
use crate::helper::aur::build::runner::fake::{FakeContainers, Ran, Scripted};
use crate::helper::aur::build::step::Step;
use crate::helper::aur::protocol::AurRefusalCode;
use crate::helper::aur::stage::plan::StagePlan;
use crate::helper::protected::ProtectedList;
use crate::helper::signals::Signals;
use crate::test_support::Scratch;

const ID: &str = "0123456789abcdef0123456789abcdef";

const PROTECTED: &str = r#"{"version":1,"repo_groups":{"ARCH":["core","extra"],"EDITION":["hyprnux-core"]},"packages":{"ARCH":["pacman"]}}"#;

const CORE: &[u8] = b"core database";
const EXTRA: &[u8] = b"extra database";

/// The base plan of a new base: the three packages and one dependency.
const PLAN: &str = "core/base-devel 1-2\ncore/archlinux-keyring 20261001-1\n\
                    extra/git 2.51.0-1\ncore/bash 5.3.0-1\n";
const LISTED: [&str; 4] = [
    "base-devel-1-2",
    "archlinux-keyring-20261001-1",
    "git-2.51.0-1",
    "bash-5.3.0-1",
];
const PROCEED: &str = ":: Proceed with installation? [Y/n] ";

/// pacman's list before its installation question.
fn listed(entries: &[&str]) -> String {
    format!(
        ":: Starting full system upgrade...\nresolving dependencies...\n\
         looking for conflicting packages...\n\nPackages ({}) {}\n\n\
         Total Installed Size:  12.34 MiB\n\n",
        entries.len(),
        entries.join("  ")
    )
}

fn base_argv(stage: &str) -> String {
    format!(
        "--root {BASE_TREE} --dbpath {BASE_DB} --cachedir /run/hyprnux-store/{ID}/cache {stage}\
         -- core/base-devel core/archlinux-keyring extra/git "
    )
}

fn plan_argv() -> String {
    base_argv("--logfile /dev/null -Sup --needed --print-format %r/%n\\ %v ")
}

fn download_argv() -> String {
    base_argv("-Suw --needed --noconfirm --ask 64 ")
}

fn commit_argv() -> String {
    base_argv("--noprogressbar -Su --needed ")
}

/// The account lines `Init`'s `systemd-sysusers` adds to the base.
const PASSWD: &[u8] = b"root:x:0:0::/root:/usr/bin/bash\n\
    aurbuild:x:1000:1000:Hyprnux AUR build:/build/home:/usr/bin/nologin\n";
const GROUP: &[u8] = b"root:x:0:root\naurbuild:x:1000:\n";

/// `Init`, which adds the build account to the base.
fn init() -> Scripted {
    init_writing(PASSWD, GROUP)
}

fn init_writing(passwd: &[u8], group: &[u8]) -> Scripted {
    Scripted {
        files: vec![
            ("etc/passwd".into(), passwd.to_vec()),
            ("etc/group".into(), group.to_vec()),
        ],
        ..Scripted::ends(Step::Init, Ok(None))
    }
}

/// A sandbox with the build account, `usr/bin/pacman` as the stand-in,
/// the protected list, and the scenario folder `fake/`.
struct Bench {
    scratch: Scratch,
    root: HelperRoot,
    /// The base commit's start fails with this error number
    /// ([`Exec::stand_in_failing_base_commit`]).
    commit_start_fails: Option<i32>,
}

impl Bench {
    fn new(label: &str) -> Self {
        let (scratch, root) = sandbox(label, true);
        let base = scratch.path();
        for dir in ["usr/bin", "usr/lib/hyprnux-store", "fake"] {
            fs::create_dir_all(base.join(dir)).unwrap();
        }
        // A hard link, so no test holds the stand-in open for writing.
        crate::test_support::place_fixture(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fake-pacman"),
            base.join("usr/bin/pacman"),
        );
        let list = base.join("usr/lib/hyprnux-store/protected-packages.json");
        fs::write(&list, PROTECTED).unwrap();
        fs::set_permissions(&list, fs::Permissions::from_mode(0o644)).unwrap();
        Self {
            scratch,
            root,
            commit_start_fails: None,
        }
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.scratch.path().join(rel)
    }

    fn base(&self, rel: &str) -> PathBuf {
        let tree = self.path(&BASE_TREE[1..]);
        if rel.is_empty() {
            tree
        } else {
            tree.join(rel)
        }
    }

    fn fake(&self, name: &str, bytes: &[u8]) {
        fs::write(self.path("fake").join(name), bytes).unwrap();
    }

    /// What a stage prints and how it ends, for every run from now on.
    fn stage(&self, stage: &str, stdout: &str, stderr: &str, status: i32) {
        self.fake(&format!("{stage}.stdout"), stdout.as_bytes());
        self.fake(&format!("{stage}.stderr"), stderr.as_bytes());
        self.fake(&format!("{stage}.status"), format!("{status}\n").as_bytes());
    }

    /// A new base's three stages, its commit answered yes.
    fn new_base(&self) {
        self.stage("base-plan", PLAN, "", 0);
        self.stage(
            "base-download",
            ":: Proceed with download? [Y/n] \n:: Retrieving packages...\n",
            "",
            0,
        );
        self.stage("base-commit", &listed(&LISTED), PROCEED, 0);
        self.fake("base-commit.local", b"+base-devel 1-2\n+git 2.51.0-1\n");
    }

    /// Each pacman run's argv, as the stand-in logged it; the log emptied.
    fn runs(&self) -> Vec<String> {
        let log = self.path("fake/pacman.log");
        let runs = fs::read_to_string(&log)
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect();
        let _ = fs::remove_file(log);
        runs
    }

    fn replies(&self) -> String {
        let replies = self.path("fake/base-commit.replies");
        let got = fs::read_to_string(&replies).unwrap_or_default();
        let _ = fs::remove_file(replies);
        got
    }

    fn stamp(&self) -> Option<Stamp> {
        let dir = self.root.open_dir(Path::new(paths::AURBUILD_DIR)).unwrap();
        read_stamp(&dir, self.root.owner())
    }

    /// B1 and B2 for real, the snapshot's databases `dbs` in the run
    /// folder's `db/sync/` as B3 leaves them, a signal first when
    /// `signal`, then `test`, B13, and nothing of the build left. Returns
    /// what `test` returned, the lines sent and the containers asked.
    fn run<T>(
        &self,
        dbs: &[(&str, &[u8])],
        script: Vec<Scripted>,
        signal: bool,
        test: impl FnOnce(&mut RealHost<'_, UnixStream, Vec<u8>>) -> T,
    ) -> (T, Vec<AurHelperMessage>, Vec<Ran>) {
        let (ours, mut theirs) = UnixStream::pair().unwrap();
        theirs.write_all(&recipe()).unwrap();
        let (signals, mut feed) = Signals::by_hand().unwrap();
        let mut lines = LineReader::new(ours);
        let mut out = Vec::new();
        let exec = match self.commit_start_fails {
            Some(errno) => Exec::stand_in_failing_base_commit(self.scratch.path(), errno),
            None => Exec::stand_in(self.scratch.path()),
        };
        let containers = FakeContainers::new(script).with_base(self.base(""));
        let ran = containers.log();
        let nodes = [node()];
        let id = BuildId::new(ID.parse().unwrap()).unwrap();
        let got = {
            let mut host = RealHost::new(
                &mut lines,
                &mut out,
                signals.fd(),
                &self.root,
                &exec,
                id,
                &nodes,
                CALLER,
                seams(plenty, containers),
            );
            host.recipes().unwrap();
            host.folders().unwrap();
            let sync = self.path(&format!("run/hyprnux-store/{ID}/db/sync"));
            for (name, bytes) in dbs {
                fs::write(sync.join(name), bytes).unwrap();
                fs::set_permissions(sync.join(name), fs::Permissions::from_mode(0o644)).unwrap();
            }
            if signal {
                feed.write_all(&[1]).unwrap();
            }
            let got = test(&mut host);
            host.end(false);
            got
        };
        nothing_left(&self.scratch);
        drop(theirs);
        let ran = ran.borrow().clone();
        (got, sent_lines(&out), ran)
    }

    /// [`run`](Self::run) of B4 alone: its end and the base it handed on.
    fn base_step(
        &self,
        dbs: &[(&str, &[u8])],
        script: Vec<Scripted>,
        signal: bool,
    ) -> (Result<BaseTree, Stop>, Option<Base>, Vec<Ran>) {
        let ((ended, base), _, ran) = self.run(dbs, script, signal, |host| {
            let ended = host.base_step();
            (ended, host.steps.base)
        });
        (ended, base, ran)
    }
}

const SNAPSHOT: [(&str, &[u8]); 2] = [("core.db", CORE), ("extra.db", EXTRA)];

fn hashes(dbs: &[(&str, &[u8])]) -> Vec<(String, String)> {
    dbs.iter()
        .map(|(name, bytes)| {
            let repo = name.strip_suffix(".db").unwrap().to_string();
            (repo, super::sha256(bytes).to_string())
        })
        .collect()
}

fn stamp_hashes(stamp: &Stamp) -> Vec<(String, String)> {
    stamp
        .databases
        .iter()
        .map(|(repo, sum)| (repo.to_string(), sum.to_string()))
        .collect()
}

fn base_unusable(ended: &Result<BaseTree, Stop>) -> bool {
    matches!(ended, Err(Stop::Refused(refusal))
        if refusal.code == AurRefusalCode::BuildCheck
            && refusal.detail.reason == Some(AurReason::BaseUnusable))
}

#[test]
fn a_new_base_is_made_brought_to_the_snapshot_and_initialised() {
    let bench = Bench::new("b4-new");
    bench.new_base();
    let ((ended, base, basedb), _, ran) = bench.run(&SNAPSHOT, vec![init()], false, |host| {
        let ended = host.base_step();
        let run = bench.path(&format!("run/hyprnux-store/{ID}/{BASE_DB_DIR}"));
        let mode = fs::symlink_metadata(&run).map(|meta| meta.permissions().mode() & 0o7777);
        let local = fs::read_link(run.join("local"));
        let sync = fs::read(run.join("sync/extra.db"));
        (ended, host.steps.base, (mode, local, sync))
    });
    assert!(matches!(ended, Ok(BaseTree::Created)), "{ended:?}");
    assert_eq!(
        base,
        Some(Base {
            tree: BaseTree::Created
        })
    );
    assert_eq!(bench.runs(), [plan_argv(), download_argv(), commit_argv()]);
    assert_eq!(bench.replies(), "y\n");
    // Init on the base, signed, with nothing to export, after the commit.
    let id = BuildId::new(ID.parse().unwrap()).unwrap();
    assert_eq!(ran.len(), 1);
    assert_eq!(ran[0].step, Step::Init);
    assert_eq!(ran[0].plan, StagePlan::Init);
    assert_eq!(
        ran[0].argv,
        container::signed(&id, SignedStep::Init, limits()).to_vec()
    );
    // The base's databases are the snapshot's; its local one the commit's.
    assert_eq!(
        fs::read(bench.base("var/lib/pacman/sync/core.db")).unwrap(),
        CORE
    );
    assert_eq!(
        fs::read(bench.base("var/lib/pacman/sync/extra.db")).unwrap(),
        EXTRA
    );
    assert!(bench
        .base("var/lib/pacman/local/git-2.51.0-1/desc")
        .is_file());
    let mode = |rel: &str| fs::metadata(bench.base(rel)).unwrap().permissions().mode() & 0o7777;
    assert_eq!(mode(""), 0o755);
    assert_eq!(mode("var/lib/pacman/sync/core.db"), 0o644);
    // The commit's mount points, made with `filesystem`'s modes, and no
    // mount left under the base. Without root, the stand-in commit runs in
    // no namespace and mounts nothing: this proves the check and the
    // folders, not the mounts (`process_aur`'s namespace tests, and the
    // VM's part).
    assert_eq!(mode("proc"), 0o555);
    assert_eq!(mode("dev"), 0o755);
    let mountinfo = fs::read("/proc/self/mountinfo").unwrap();
    assert_eq!(mount_under(&mountinfo, &bench.base("")), None);
    // The stamp, last: the snapshot and a finished Init.
    let stamp = bench.stamp().expect("a stamp");
    assert_eq!(stamp_hashes(&stamp), hashes(&SNAPSHOT));
    assert!(stamp.init);
    let stamp_mode = fs::metadata(bench.path("var/lib/hyprnux-store/aurbuild/base.json"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(stamp_mode & 0o7777, 0o600);
    // basedb/: made like db/, its local the base's, its sync the snapshot.
    let (mode, local, sync) = basedb;
    assert_eq!(mode.unwrap(), 0o711);
    assert_eq!(local.unwrap(), bench.base("var/lib/pacman/local"));
    assert_eq!(sync.unwrap(), EXTRA);
}

#[test]
fn a_current_base_runs_nothing_and_a_newer_snapshot_upgrades_it_without_init() {
    let bench = Bench::new("b4-current");
    bench.new_base();
    let (ended, ..) = bench.base_step(&SNAPSHOT, vec![init()], false);
    assert!(matches!(ended, Ok(BaseTree::Created)), "{ended:?}");
    bench.runs();
    bench.replies();

    // The same snapshot: no pacman run, no container (none scripted).
    let (ended, base, ran) = bench.base_step(&SNAPSHOT, vec![], false);
    assert!(matches!(ended, Ok(BaseTree::Current)), "{ended:?}");
    assert_eq!(
        base,
        Some(Base {
            tree: BaseTree::Current
        })
    );
    assert_eq!(bench.runs(), Vec::<String>::new());
    assert!(ran.is_empty());

    // A newer extra.db with nothing to upgrade: the stamp follows it.
    let newer: [(&str, &[u8]); 2] = [("core.db", CORE), ("extra.db", b"newer extra")];
    bench.stage("base-plan", "", "", 0);
    let (ended, _, ran) = bench.base_step(&newer, vec![], false);
    assert!(matches!(ended, Ok(BaseTree::Current)), "{ended:?}");
    assert_eq!(bench.runs(), [plan_argv()]);
    assert!(ran.is_empty());
    assert_eq!(stamp_hashes(&bench.stamp().unwrap()), hashes(&newer));

    // Newer again, with an upgrade: plan, download, commit; no Init.
    let newest: [(&str, &[u8]); 2] = [("core.db", CORE), ("extra.db", b"newest extra")];
    bench.stage("base-plan", "extra/git 2.52.0-1\n", "", 0);
    bench.stage("base-commit", &listed(&["git-2.52.0-1"]), PROCEED, 0);
    bench.fake("base-commit.local", b"-git\n+git 2.52.0-1\n");
    let (ended, base, ran) = bench.base_step(&newest, vec![], false);
    assert!(matches!(ended, Ok(BaseTree::Updated)), "{ended:?}");
    assert_eq!(
        base,
        Some(Base {
            tree: BaseTree::Updated
        })
    );
    assert_eq!(bench.runs(), [plan_argv(), download_argv(), commit_argv()]);
    assert_eq!(bench.replies(), "y\n");
    assert!(ran.is_empty());
    assert!(bench.base("var/lib/pacman/local/git-2.52.0-1").is_dir());
    assert_eq!(
        fs::read(bench.base("var/lib/pacman/sync/extra.db")).unwrap(),
        b"newest extra"
    );
    assert_eq!(stamp_hashes(&bench.stamp().unwrap()), hashes(&newest));
}

#[test]
fn a_base_without_a_readable_stamp_is_deleted_and_made_again() {
    for (case, stamp) in [
        ("none", None),
        ("bad json", Some((b"{".to_vec(), 0o600))),
        ("readable by others", Some((Vec::new(), 0o644))),
        ("init unfinished", Some((Vec::new(), 0o600))),
        ("of version 1", Some((Vec::new(), 0o600))),
    ] {
        let bench = Bench::new("b4-stale");
        bench.new_base();
        let (ended, ..) = bench.base_step(&SNAPSHOT, vec![init()], false);
        assert!(matches!(ended, Ok(BaseTree::Created)), "{case}: {ended:?}");
        bench.runs();
        bench.replies();
        fs::write(bench.base("left-behind"), b"x").unwrap();
        let at = bench.path("var/lib/hyprnux-store/aurbuild/base.json");
        match stamp {
            None => fs::remove_file(&at).unwrap(),
            Some((bytes, mode)) => {
                let bytes = if bytes.is_empty() {
                    let mut stamp = bench.stamp().unwrap();
                    stamp.init = case != "init unfinished";
                    let mut json = serde_json::to_value(&stamp).unwrap();
                    if case == "of version 1" {
                        json["version"] = 1.into();
                    }
                    serde_json::to_vec(&json).unwrap()
                } else {
                    bytes
                };
                fs::write(&at, bytes).unwrap();
                fs::set_permissions(&at, fs::Permissions::from_mode(mode)).unwrap();
            }
        }
        let (ended, _, ran) = bench.base_step(&SNAPSHOT, vec![init()], false);
        assert!(matches!(ended, Ok(BaseTree::Created)), "{case}: {ended:?}");
        assert!(!bench.base("left-behind").exists(), "{case}");
        assert_eq!(
            bench.runs(),
            [plan_argv(), download_argv(), commit_argv()],
            "{case}"
        );
        assert_eq!(ran.len(), 1, "{case}");
        assert!(bench.stamp().unwrap().init, "{case}");
    }
}

#[test]
fn a_failed_base_stage_or_init_deletes_the_base_and_leaves_no_stamp() {
    type Setup = fn(&Bench);
    let cases: [(&str, Setup, usize, Option<Scripted>); 10] = [
        (
            "a package from outside ARCH",
            |bench| {
                bench.stage(
                    "base-plan",
                    &format!("{PLAN}hyprnux-core/bash 9-1\n"),
                    "",
                    0,
                )
            },
            1,
            None,
        ),
        (
            "an unreadable plan",
            |bench| bench.stage("base-plan", "core/bash\n", "", 0),
            1,
            None,
        ),
        (
            "a failed download",
            |bench| bench.stage("base-download", "", "error: failed retrieving file\n", 1),
            2,
            None,
        ),
        (
            "a commit listing what the plan did not",
            |bench| {
                let mut other = LISTED.to_vec();
                other.push("sudo-1.9-1");
                bench.stage("base-commit", &listed(&other), PROCEED, 0);
            },
            3,
            None,
        ),
        (
            "a commit that fails after its yes",
            |bench| bench.stage("base-commit", &listed(&LISTED), PROCEED, 1),
            3,
            None,
        ),
        (
            "a commit whose hook failed",
            // pacman goes on and ends 0; its line is the only sign.
            |bench| {
                bench.fake(
                    "base-commit.after",
                    b":: Running post-transaction hooks...\n\
                      (1/2) Creating temporary files...\n\
                      stderr: error: command failed to execute correctly\n\
                      (2/2) Arming ConditionNeedsUpdate...\n",
                )
            },
            3,
            None,
        ),
        (
            "a failed Init",
            |_| {},
            3,
            Some(Scripted::ends(
                Step::Init,
                Err(Stop::refused(AurRefusalCode::BuildFailed, None)),
            )),
        ),
        // systemd-sysusers ends 0 even when it added nothing.
        (
            "an Init that added no account",
            |_| {},
            3,
            Some(Scripted::ends(Step::Init, Ok(None))),
        ),
        (
            "an Init whose account is in another group",
            |_| {},
            3,
            Some(init_writing(
                b"aurbuild:x:1000:100:Hyprnux AUR build:/build/home:/usr/bin/nologin\n",
                GROUP,
            )),
        ),
        (
            "an Init that left another entry of the build id",
            |_| {},
            3,
            Some(init_writing(PASSWD, b"aurbuild:x:1000:\nusers:x:1000:\n")),
        ),
    ];
    for (case, setup, runs, init) in cases {
        let bench = Bench::new("b4-fail");
        bench.new_base();
        setup(&bench);
        let script = init.into_iter().collect();
        let (ended, base, _) = bench.base_step(&SNAPSHOT, script, false);
        if case == "a failed Init" {
            assert!(
                matches!(&ended, Err(Stop::Refused(r)) if r.code == AurRefusalCode::BuildFailed),
                "{case}: {ended:?}"
            );
        } else {
            assert!(base_unusable(&ended), "{case}: {ended:?}");
        }
        assert_eq!(base, None, "{case}");
        assert_eq!(bench.runs().len(), runs, "{case}");
        assert!(!bench.base("").exists(), "{case}: the base is left");
        assert!(bench.stamp().is_none(), "{case}: a stamp is left");
        if case.starts_with("a commit listing") {
            assert_eq!(bench.replies(), "n\n", "{case}");
        }
    }
}

/// A base commit whose pacman does not start (here as the death check's
/// `ESRCH` once made it) is a failed base stage: `build_check`,
/// `base_unusable`, never an internal end with no answer; the base is
/// deleted, with no stamp, no mount and no process left.
#[test]
fn a_base_commit_that_does_not_start_refuses_base_unusable() {
    let mut bench = Bench::new("b4-commit-no-start");
    bench.new_base();
    bench.commit_start_fails = Some(libc::ESRCH);
    let (ended, base, ran) = bench.base_step(&SNAPSHOT, vec![], false);
    assert!(base_unusable(&ended), "{ended:?}");
    assert_eq!(base, None);
    // The plan and the download ran; the commit never did, nor Init.
    assert_eq!(bench.runs(), [plan_argv(), download_argv()]);
    assert!(ran.is_empty());
    assert!(!bench.base("").exists(), "the base is left");
    assert!(bench.stamp().is_none(), "a stamp is left");
    let mountinfo = fs::read("/proc/self/mountinfo").unwrap();
    assert_eq!(mount_under(&mountinfo, &bench.base("")), None);
}

#[test]
fn an_upgrade_that_fails_deletes_the_base_it_had() {
    let bench = Bench::new("b4-upgrade-fails");
    bench.new_base();
    let (ended, ..) = bench.base_step(&SNAPSHOT, vec![init()], false);
    assert!(matches!(ended, Ok(BaseTree::Created)), "{ended:?}");
    bench.stage("base-plan", "extra/git 2.52.0-1\n", "", 0);
    bench.stage("base-commit", &listed(&["git-2.52.0-1"]), PROCEED, 1);
    let newer: [(&str, &[u8]); 2] = [("core.db", CORE), ("extra.db", b"newer extra")];
    let (ended, base, _) = bench.base_step(&newer, vec![], false);
    assert!(base_unusable(&ended), "{ended:?}");
    assert_eq!(base, None);
    assert!(!bench.base("").exists());
    assert!(bench.stamp().is_none());
}

#[test]
fn a_regular_dev_null_after_the_commit_deletes_the_base() {
    let bench = Bench::new("b4-dev-null");
    bench.new_base();
    let (ended, ..) = bench.base_step(&SNAPSHOT, vec![init()], false);
    assert!(matches!(ended, Ok(BaseTree::Created)), "{ended:?}");
    // What a write to /dev/null with no /dev mounted leaves.
    fs::write(bench.base("dev/null"), b"").unwrap();
    bench.stage("base-plan", "extra/git 2.52.0-1\n", "", 0);
    bench.stage("base-commit", &listed(&["git-2.52.0-1"]), PROCEED, 0);
    bench.fake("base-commit.local", b"-git\n+git 2.52.0-1\n");
    let newer: [(&str, &[u8]); 2] = [("core.db", CORE), ("extra.db", b"newer extra")];
    let (ended, base, _) = bench.base_step(&newer, vec![], false);
    assert!(base_unusable(&ended), "{ended:?}");
    assert_eq!(base, None);
    assert!(!bench.base("").exists());
    assert!(bench.stamp().is_none());
}

#[test]
fn dev_null_is_regular_only_for_a_regular_file_nothing_followed() {
    let scratch = Scratch::new("b4-dev-null-check");
    let base = scratch.path();
    let open = || {
        rustix::fs::open(
            base,
            rustix::fs::OFlags::RDONLY | rustix::fs::OFlags::DIRECTORY,
            rustix::fs::Mode::empty(),
        )
        .unwrap()
    };
    // No dev/, then no null: nothing to refuse.
    assert_eq!(dev_null_is_regular(&open()), Ok(false));
    fs::create_dir(base.join("dev")).unwrap();
    assert_eq!(dev_null_is_regular(&open()), Ok(false));
    // A link to a regular file is not followed; a FIFO is no regular file.
    fs::write(base.join("file"), b"").unwrap();
    std::os::unix::fs::symlink(base.join("file"), base.join("dev/null")).unwrap();
    assert_eq!(dev_null_is_regular(&open()), Ok(false));
    fs::remove_file(base.join("dev/null")).unwrap();
    rustix::fs::mknodat(
        rustix::fs::CWD,
        base.join("dev/null"),
        rustix::fs::FileType::Fifo,
        rustix::fs::Mode::from_raw_mode(0o600),
        0,
    )
    .unwrap();
    assert_eq!(dev_null_is_regular(&open()), Ok(false));
    fs::remove_file(base.join("dev/null")).unwrap();
    fs::write(base.join("dev/null"), b"").unwrap();
    assert_eq!(dev_null_is_regular(&open()), Ok(true));
    // dev itself a link: refused, not followed.
    fs::remove_dir_all(base.join("dev")).unwrap();
    fs::create_dir(base.join("elsewhere")).unwrap();
    fs::write(base.join("elsewhere/null"), b"").unwrap();
    std::os::unix::fs::symlink(base.join("elsewhere"), base.join("dev")).unwrap();
    assert!(dev_null_is_regular(&open()).is_err());
}

#[test]
fn a_mount_left_under_the_base_refuses_it() {
    let scratch = Scratch::new("b4-mount-left");
    let here = scratch.path();
    let base = rustix::fs::open(
        here,
        rustix::fs::OFlags::RDONLY | rustix::fs::OFlags::DIRECTORY,
        rustix::fs::Mode::empty(),
    )
    .unwrap();
    let table = |point: &Path| {
        format!(
            "22 1 0:5 / /proc rw,nosuid - proc proc rw\n\
             90 22 0:61 / {} rw,nosuid - proc proc rw,hidepid=invisible\n",
            point.display()
        )
    };
    assert_eq!(
        left_in(table(Path::new("/elsewhere")).as_bytes(), &base, here),
        Ok(())
    );
    let left = left_in(table(&here.join("proc")).as_bytes(), &base, here);
    assert!(
        matches!(&left, Err(why) if why.starts_with("a mount is left at")),
        "{left:?}"
    );
}

#[test]
fn a_mount_under_the_base_is_found_with_its_escapes_read() {
    let here = Path::new("/var/lib/hyprnux-store/aurbuild/base");
    let line = |point: &str| {
        format!("36 35 98:0 / {point} rw,noatime master:1 - ext3 /dev/root rw,errors=continue\n")
    };
    let table = |points: &[&str]| points.iter().map(|point| line(point)).collect::<String>();
    // None: the base's parent, a sibling sharing its prefix.
    let none = table(&[
        "/",
        "/var/lib/hyprnux-store/aurbuild",
        "/var/lib/hyprnux-store/aurbuild/base2",
    ]);
    assert_eq!(mount_under(none.as_bytes(), here), None);
    // The base itself, below it, and below it through an escaped space.
    for (point, found) in [
        ("/var/lib/hyprnux-store/aurbuild/base", here.to_path_buf()),
        (
            "/var/lib/hyprnux-store/aurbuild/base/proc",
            here.join("proc"),
        ),
        (
            "/var/lib/hyprnux-store/aurbuild/base/a\\040b",
            here.join("a b"),
        ),
    ] {
        let got = mount_under(format!("{none}{}", line(point)).as_bytes(), here);
        assert_eq!(got, Some(found), "{point}");
    }
    // An escaped name that only looks like the base is not it.
    let looks = table(&["/var/lib/hyprnux-store/aurbuild/base\\040x"]);
    assert_eq!(mount_under(looks.as_bytes(), here), None);
    // A short line or none at all proves nothing found.
    assert_eq!(mount_under(b"36 35 98:0 /\n\n", here), None);
}

#[test]
fn a_cancel_before_a_base_stage_runs_nothing_and_deletes_the_base() {
    let bench = Bench::new("b4-cancel");
    bench.new_base();
    let (ended, base, ran) = bench.base_step(&SNAPSHOT, vec![init()], true);
    assert!(matches!(ended, Err(Stop::Cancelled)), "{ended:?}");
    assert_eq!(base, None);
    assert_eq!(bench.runs(), Vec::<String>::new());
    assert!(ran.is_empty());
    assert!(!bench.base("").exists());
    assert!(bench.stamp().is_none());
}

#[test]
fn a_snapshot_database_that_cannot_be_trusted_refuses_before_anything() {
    let bench = Bench::new("b4-untrusted");
    bench.new_base();
    for case in ["a link", "group writable", "no database"] {
        let ((ended, base), _, _) = bench.run(
            if case == "no database" {
                &SNAPSHOT[..0]
            } else {
                &SNAPSHOT[..]
            },
            vec![],
            false,
            |host| {
                let sync = bench.path(&format!("run/hyprnux-store/{ID}/db/sync"));
                match case {
                    "a link" => {
                        fs::remove_file(sync.join("core.db")).unwrap();
                        std::os::unix::fs::symlink(bench.path("etc/passwd"), sync.join("core.db"))
                            .unwrap();
                    }
                    "group writable" => fs::set_permissions(
                        sync.join("extra.db"),
                        fs::Permissions::from_mode(0o664),
                    )
                    .unwrap(),
                    _ => {}
                }
                let ended = host.base_step();
                (ended, host.steps.base)
            },
        );
        assert!(
            matches!(&ended, Err(Stop::Refused(r))
                if r.code == AurRefusalCode::UnsafeInstall
                    && r.detail.reason == Some(AurReason::RunFolder)),
            "{case}: {ended:?}"
        );
        assert_eq!(base, None, "{case}");
        assert_eq!(bench.runs(), Vec::<String>::new(), "{case}");
        assert!(!bench.base("").exists(), "{case}");
    }
}

#[test]
fn every_base_package_comes_from_the_arch_group() {
    let list = ProtectedList::parse(PROTECTED.as_bytes()).unwrap();
    let plan = |text: &str| parse_root_plan(text.as_bytes(), b"", Exit::Code(0)).unwrap();
    assert!(check_base_plan(&list, &plan(PLAN)).is_ok());
    assert!(check_base_plan(&list, &plan("")).is_ok());
    for outside in ["hyprnux-core/zsh 5.9-1\n", "chaotic/yay 12.4.2-1\n"] {
        let ended = check_base_plan(&list, &plan(&format!("{PLAN}{outside}")));
        assert!(
            matches!(&ended, Err(Stop::Refused(r))
                if r.detail.reason == Some(AurReason::BaseUnusable)),
            "{outside}"
        );
    }
}

#[test]
fn the_base_paths_agree_with_the_build_s() {
    assert_eq!(BASE_TREE, paths::BASE_TREE);
    assert_eq!(BASE_DB, format!("{}/var/lib/pacman", paths::BASE_TREE));
    assert_eq!(paths::BASE_TREE, format!("{}/base", paths::AURBUILD_DIR));
    let id = BuildId::new(ID.parse().unwrap()).unwrap();
    assert_eq!(
        HelperBaseDb::new(id.transaction()).as_os_str(),
        format!("{}/{BASE_DB_DIR}", paths::run(&id)).as_str()
    );
    assert_eq!(STAMP_NAME, "base.json");
}
