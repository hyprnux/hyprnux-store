//! Reading back what an earlier session left, on sandbox folders: the
//! verdict table, the result file's checks, the trapped id, two instances
//! and their locks, and settling.

use std::fs;
use std::os::fd::{BorrowedFd, OwnedFd, RawFd};
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::mpsc::RecvTimeoutError;
use std::sync::Mutex;
use std::time::Duration;

use rustix::fs::{Mode, OFlags};

use super::super::{
    file_name, AurRecord, EndState, Entry, IntentKind, Kind, Record, TransactionRecord, FOLDER,
    VERSION,
};
use super::*;
use crate::backend::sim::fixtures::{name, pacman_like};
use crate::backend::sim::SimCapabilities;
use crate::backend::traits::Installer;
use crate::backend::types::CancelToken;
use crate::helper::protocol::{
    to_line, CommitResult, Detail, HelperMessage, Refusal, RefusalCode, ResultStatus,
};
use crate::helper::run_dir::{result_name, RunBase, RunDirError, RESULT_MAX};
use crate::ident::SourceId;
use crate::planner::action::{Changed, Intent, Lane, StoreErrorKind};
use crate::planner::engine::Ended;
use crate::planner::job::Recorder;
use crate::planner::{HelperFailure, Progress};
use crate::state_dir::StateDir;
use crate::test_support::Scratch;

fn id(n: u32) -> ActionId {
    format!("{n:032x}").parse().unwrap()
}

fn run(n: u32) -> TransactionId {
    format!("{n:032x}").parse().unwrap()
}

fn plan() -> TransactionRecord {
    let plan = pacman_like(SimCapabilities::ALL)
        .plan_install(&[name("vlc")], &CancelToken::new())
        .unwrap();
    TransactionRecord::of(&plan)
}

/// A record cut short at `milestone`, started at `1000 + n`.
fn record(n: u32, lane: Lane, milestone: Milestone, helper: Option<TransactionId>) -> Record {
    Record {
        version: VERSION,
        id: id(n),
        lane,
        intent: IntentKind::Update,
        started_at: 1000 + u64::from(n),
        ended_at: None,
        milestone,
        helper,
        plan: plan(),
        state: None,
        failure: None,
        changed: None,
        output: None,
        aur: None,
        origin: None,
    }
}

/// An AUR install whose build ran as `build` and whose install, if any,
/// as `install`; `helper` names the latest.
fn aur_record(n: u32, build: u32, install: Option<u32>) -> Record {
    let latest = install.unwrap_or(build);
    Record {
        plan: TransactionRecord::aur(),
        aur: Some(AurRecord {
            packages: vec![name("yay")],
            network: false,
            build: Some(run(build)),
            install: install.map(run),
        }),
        intent: IntentKind::Install,
        ..record(n, Lane::Root, Milestone::Committing, Some(run(latest)))
    }
}

fn ended(n: u32) -> Record {
    Record {
        ended_at: Some(2000),
        state: Some(EndState::Done),
        ..record(n, Lane::Root, Milestone::Ended, Some(run(n)))
    }
}

fn user() -> Lane {
    Lane::User(SourceId::Flatpak)
}

/// The word of a `protected` refusal.
fn protected() -> StoreErrorKind {
    StoreErrorKind::Helper(HelperFailure::Protected)
}

fn evidence(results: &[(u32, ResultSeen)], units: &[(u32, UnitSeen)]) -> Evidence {
    Evidence {
        results: results.iter().map(|(n, seen)| (run(*n), *seen)).collect(),
        units: units.iter().map(|(n, seen)| (run(*n), *seen)).collect(),
    }
}

/// One row of the verdict table: the lane, the milestone, the run named,
/// its result file and unit as seen, and the verdict.
type Case = (
    Lane,
    Milestone,
    Option<u32>,
    Option<ResultSeen>,
    Option<UnitSeen>,
    Verdict,
);

#[test]
fn the_verdict_follows_lane_milestone_result_and_unit() {
    use Milestone::{Accepted, Committing, Started};
    use ResultSeen::{Absent, Unreadable};
    use Verdict::{NothingChanged, StillRunning, Unknown};
    let done = ResultSeen::Ended(RunEnd::Done);
    let cases: &[Case] = &[
        // Root, before the point of no return: the journal's promise.
        (Lane::Root, Started, None, None, None, NothingChanged),
        (Lane::Root, Accepted, Some(1), None, None, NothingChanged),
        // Whatever a file says, a root action that never reached
        // `committing` changed nothing.
        (
            Lane::Root,
            Accepted,
            Some(1),
            Some(done),
            Some(UnitSeen::Active),
            NothingChanged,
        ),
        // Committing: the result file says how it ended.
        (
            Lane::Root,
            Committing,
            Some(1),
            Some(done),
            None,
            Verdict::Ended(RunEnd::Done),
        ),
        (
            Lane::Root,
            Committing,
            Some(1),
            Some(done),
            Some(UnitSeen::Active),
            Verdict::Ended(RunEnd::Done),
        ),
        (
            Lane::Root,
            Committing,
            Some(1),
            Some(ResultSeen::Ended(RunEnd::DoneWithProblems)),
            None,
            Verdict::Ended(RunEnd::DoneWithProblems),
        ),
        (
            Lane::Root,
            Committing,
            Some(1),
            Some(ResultSeen::Ended(RunEnd::Incomplete)),
            None,
            Verdict::Ended(RunEnd::Incomplete),
        ),
        (
            Lane::Root,
            Committing,
            Some(1),
            Some(ResultSeen::Ended(RunEnd::Refused(protected()))),
            None,
            Verdict::Ended(RunEnd::Refused(protected())),
        ),
        // No file yet: the unit decides.
        (
            Lane::Root,
            Committing,
            Some(1),
            Some(Absent),
            Some(UnitSeen::Active),
            StillRunning,
        ),
        (
            Lane::Root,
            Committing,
            Some(1),
            Some(Absent),
            Some(UnitSeen::Gone),
            Unknown,
        ),
        (Lane::Root, Committing, Some(1), Some(Absent), None, Unknown),
        // A file refused by the check is never a success, unit or not.
        (
            Lane::Root,
            Committing,
            Some(1),
            Some(Unreadable),
            None,
            Unknown,
        ),
        (
            Lane::Root,
            Committing,
            Some(1),
            Some(Unreadable),
            Some(UnitSeen::Active),
            Unknown,
        ),
        // Not looked at, or no run named.
        (Lane::Root, Committing, Some(1), None, None, Unknown),
        (Lane::Root, Committing, None, None, None, Unknown),
        // A user lane goes on past a failed write: its milestone proves
        // nothing, and it has no result file.
        (user(), Started, None, None, None, Unknown),
        (user(), Accepted, None, None, None, Unknown),
        (user(), Committing, Some(1), Some(done), None, Unknown),
    ];
    for (lane, milestone, helper, result, unit, want) in cases {
        let record = record(7, *lane, *milestone, helper.map(run));
        let evidence = Evidence {
            results: result.iter().map(|seen| (run(1), *seen)).collect(),
            units: unit.iter().map(|seen| (run(1), *seen)).collect(),
        };
        assert_eq!(
            verdict(&record, &evidence),
            *want,
            "{lane:?} {milestone:?} {helper:?} {result:?} {unit:?}"
        );
    }
}

#[test]
fn an_aur_record_trusts_its_installs_run_only() {
    let done = evidence(
        &[
            (2, ResultSeen::Ended(RunEnd::Done)),
            (3, ResultSeen::Ended(RunEnd::Done)),
        ],
        &[],
    );
    // The install's run is the one that committed.
    assert_eq!(
        verdict(&aur_record(1, 2, Some(3)), &done),
        Verdict::Ended(RunEnd::Done)
    );
    // Committing with no install run named: not a state the journal
    // writes, so nobody can say; the build's result is not read as one.
    assert_eq!(verdict(&aur_record(1, 2, None), &done), Verdict::Unknown);
    // `helper` that is not the install's run.
    let mut other = aur_record(1, 2, Some(3));
    other.helper = Some(run(2));
    assert_eq!(verdict(&other, &done), Verdict::Unknown);
    // Before the install's point of no return, nothing changed.
    let mut building = aur_record(1, 2, None);
    building.milestone = Milestone::Accepted;
    assert_eq!(verdict(&building, &done), Verdict::NothingChanged);
}

#[test]
fn only_unended_records_are_listed_in_the_order_given() {
    let records = [
        record(3, Lane::Root, Milestone::Committing, Some(run(3))),
        ended(2),
        record(1, Lane::Root, Milestone::Started, None),
    ];
    let listed = interrupted(&records, &Evidence::default());
    let ids: Vec<_> = listed
        .iter()
        .map(|found| found.record.id().clone())
        .collect();
    assert_eq!(ids, [id(3), id(1)]);
    assert_eq!(listed[0].verdict, Verdict::Unknown);
    assert_eq!(listed[1].verdict, Verdict::NothingChanged);
    assert_eq!(listed[1].record, records[2]);
}

/// A sandbox state folder and a sandbox `/` with `run/hyprnux-store`, and
/// a journal that opened (and holds) its folder.
struct Bench {
    scratch: Scratch,
    root: HelperRoot,
    journal: Journal,
}

impl Bench {
    fn new(label: &str) -> Self {
        let scratch = Scratch::new(label);
        let base = scratch.path().join("root");
        for dir in [
            base.clone(),
            base.join("run"),
            base.join("run/hyprnux-store"),
        ] {
            fs::create_dir(&dir).unwrap();
            fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let root = HelperRoot::sandbox(&base, rustix::process::geteuid().as_raw()).unwrap();
        let journal = Journal::new(StateDir::Sandbox(scratch.path().join("state")));
        // Opens the folder, and takes its lock.
        journal.prune();
        Self {
            scratch,
            root,
            journal,
        }
    }

    fn folder(&self) -> PathBuf {
        self.scratch
            .path()
            .join("state")
            .join("hyprnux-store")
            .join(FOLDER)
    }

    fn store(&self) -> PathBuf {
        self.scratch.path().join("root/run/hyprnux-store")
    }

    fn record_path(&self, n: u32) -> PathBuf {
        self.folder().join(file_name(&id(n), Kind::Record))
    }

    fn put(&self, record: &Record) {
        self.put_json(record.id(), &serde_json::to_value(record).unwrap());
    }

    fn put_json(&self, id: &ActionId, value: &serde_json::Value) {
        let path = self.folder().join(file_name(id, Kind::Record));
        let _ = fs::remove_file(&path);
        fs::write(&path, serde_json::to_vec(value).unwrap()).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    }

    fn json(&self, n: u32) -> serde_json::Value {
        serde_json::from_slice(&fs::read(self.record_path(n)).unwrap()).unwrap()
    }

    /// `<run>.json` in the sandbox's `/run/hyprnux-store`, at `mode`.
    fn put_result(&self, run: &TransactionId, bytes: &[u8], mode: u32) {
        let path = self.store().join(result_name(run));
        let _ = fs::remove_file(&path);
        fs::write(&path, bytes).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
    }

    /// The verdicts, once no other instance holds the folder: see
    /// [`once_free`].
    fn verdicts(&self) -> Vec<(ActionId, Verdict)> {
        once_free(|| self.journal.recovery(&self.root))
            .unwrap()
            .into_iter()
            .map(|found| (found.record.id().clone(), found.verdict))
            .collect()
    }

    /// Settles `id(n)` with its run's unit looked at, and gone.
    fn settle(&self, n: u32) -> Result<Settled, RecoveryError> {
        self.journal
            .settle(&self.root, &id(n), Some(UnitSeen::Gone))
    }

    fn verdict_of(&self, n: u32) -> Option<Verdict> {
        self.verdicts()
            .into_iter()
            .find_map(|(found, verdict)| (found == id(n)).then_some(verdict))
    }
}

/// How long [`once_free`] waits for a lock copied into a forked child to go.
const COPY_GONE_WITHIN: Duration = Duration::from_secs(10);

/// `attempt`, again while it is refused as [`RecoveryError::HeldElsewhere`],
/// for at most [`COPY_GONE_WITHIN`], then what it answered.
///
/// For the calls a test makes once every other instance of the folder is
/// dropped. A `flock` lives as long as any copy of the descriptor does, and
/// the tests of this crate run in threads of one process: a child another
/// test forks meanwhile holds a copy of every descriptor this process has
/// open (the dropped instance's folder, among them) until its `exec`, a few
/// milliseconds, a lot more under load. Only the calls that expect a refusal
/// keep their one try.
fn once_free<T>(mut attempt: impl FnMut() -> Result<T, RecoveryError>) -> Result<T, RecoveryError> {
    let end = std::time::Instant::now() + COPY_GONE_WITHIN;
    loop {
        match attempt() {
            Err(RecoveryError::HeldElsewhere) if std::time::Instant::now() < end => {
                std::thread::sleep(Duration::from_millis(2));
            }
            answer => return answer,
        }
    }
}

fn result_line(status: ResultStatus) -> Vec<u8> {
    to_line(&HelperMessage::Result(CommitResult {
        status,
        changed: vec![name("vlc")],
        pacnew: Vec::new(),
        hook_failures: Vec::new(),
        store_updated: false,
    }))
}

fn refused_line() -> Vec<u8> {
    to_line(&HelperMessage::Refused(Refusal {
        code: RefusalCode::Protected,
        detail: Detail::default(),
    }))
}

fn committing(n: u32) -> Record {
    record(n, Lane::Root, Milestone::Committing, Some(run(n)))
}

#[test]
fn the_recovery_reads_each_runs_result_file() {
    let bench = Bench::new("recovery-results");
    for (n, line) in [
        (1, result_line(ResultStatus::Done)),
        (2, result_line(ResultStatus::DoneWithProblems)),
        (3, result_line(ResultStatus::Incomplete)),
        (4, refused_line()),
    ] {
        bench.put(&committing(n));
        bench.put_result(&run(n), &line, 0o644);
    }
    // No result file: no unit is looked at here, so nobody can say.
    bench.put(&committing(5));
    bench.put(&record(6, Lane::Root, Milestone::Accepted, Some(run(6))));
    bench.put(&record(7, user(), Milestone::Committing, None));
    bench.put(&ended(8));
    bench.put_result(&run(8), &result_line(ResultStatus::Done), 0o644);

    // The latest started first, the ended one left out.
    assert_eq!(
        bench.verdicts(),
        [
            (id(7), Verdict::Unknown),
            (id(6), Verdict::NothingChanged),
            (id(5), Verdict::Unknown),
            (id(4), Verdict::Ended(RunEnd::Refused(protected()))),
            (id(3), Verdict::Ended(RunEnd::Incomplete)),
            (id(2), Verdict::Ended(RunEnd::DoneWithProblems)),
            (id(1), Verdict::Ended(RunEnd::Done)),
        ]
    );
}

#[test]
fn a_result_file_the_check_refuses_is_unknown() {
    let bench = Bench::new("recovery-refused-result");
    bench.put(&committing(1));
    let done = result_line(ResultStatus::Done);
    let path = bench.store().join(result_name(&run(1)));

    bench.put_result(&run(1), &done, 0o644);
    assert_eq!(bench.verdict_of(1), Some(Verdict::Ended(RunEnd::Done)));

    // Another mode.
    for mode in [0o600, 0o664, 0o4644] {
        bench.put_result(&run(1), &done, mode);
        assert_eq!(bench.verdict_of(1), Some(Verdict::Unknown), "{mode:o}");
    }

    // A link to a good file.
    let outside = bench.scratch.path().join("outside.json");
    fs::write(&outside, &done).unwrap();
    fs::set_permissions(&outside, fs::Permissions::from_mode(0o644)).unwrap();
    fs::remove_file(&path).unwrap();
    symlink(&outside, &path).unwrap();
    assert_eq!(bench.verdict_of(1), Some(Verdict::Unknown));

    // Up to the cap it reads; one byte more, it does not.
    let mut padded = done.clone();
    padded.resize(usize::try_from(RESULT_MAX).unwrap(), b' ');
    bench.put_result(&run(1), &padded, 0o644);
    assert_eq!(bench.verdict_of(1), Some(Verdict::Ended(RunEnd::Done)));
    padded.push(b' ');
    bench.put_result(&run(1), &padded, 0o644);
    assert_eq!(bench.verdict_of(1), Some(Verdict::Unknown));

    // Not a result: garbage, another message, an unknown field.
    for bytes in [
        b"not json".to_vec(),
        b"{\"t\":\"cancelled\"}\n".to_vec(),
        b"{\"t\":\"result\",\"status\":\"done\",\"changed\":[],\"pacnew\":[],\"hook_failures\":[],\"store_updated\":false,\"extra\":1}\n".to_vec(),
    ] {
        bench.put_result(&run(1), &bytes, 0o644);
        assert_eq!(bench.verdict_of(1), Some(Verdict::Unknown));
    }

    // A folder, a fifo.
    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();
    assert_eq!(bench.verdict_of(1), Some(Verdict::Unknown));
    fs::remove_dir(&path).unwrap();
    rustix::fs::mknodat(
        rustix::fs::CWD,
        path.as_path(),
        rustix::fs::FileType::Fifo,
        Mode::from_raw_mode(0o644),
        0,
    )
    .unwrap();
    assert_eq!(bench.verdict_of(1), Some(Verdict::Unknown));
    fs::remove_file(&path).unwrap();
    bench.put_result(&run(1), &done, 0o644);

    // The folder of another owner (chown needs root: the owner expected is
    // changed instead, the same check), or open to others.
    let euid = rustix::process::geteuid().as_raw();
    let other = HelperRoot::sandbox(bench.root.base(), euid.wrapping_add(1)).unwrap();
    let found = bench.journal.recovery(&other).unwrap();
    assert_eq!(found[0].verdict, Verdict::Unknown);
    fs::set_permissions(bench.store(), fs::Permissions::from_mode(0o775)).unwrap();
    assert_eq!(bench.verdict_of(1), Some(Verdict::Unknown));
    fs::set_permissions(bench.store(), fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(bench.verdict_of(1), Some(Verdict::Ended(RunEnd::Done)));

    // No `/run/hyprnux-store` at all (a reboot): absent, so unknown.
    fs::remove_file(&path).unwrap();
    fs::remove_dir(bench.store()).unwrap();
    assert_eq!(bench.verdict_of(1), Some(Verdict::Unknown));
}

#[test]
fn a_trapped_run_id_reads_no_file_and_is_never_settled() {
    for trapped in [
        "../../etc/x",
        "a/b",
        "..",
        ".",
        "",
        "0123456789abcdef\0",
        "/etc/x",
    ] {
        assert!(trapped.parse::<TransactionId>().is_err(), "{trapped:?}");
    }

    let bench = Bench::new("recovery-trapped");
    // A good result where each trapped name would lead.
    let done = result_line(ResultStatus::Done);
    let run_dir = bench.store().parent().unwrap().to_owned();
    for (dir, file) in [(&run_dir, "x.json"), (&bench.store(), "b.json")] {
        let path = dir.join(file);
        fs::write(&path, &done).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    }
    fs::create_dir(bench.store().join("a")).unwrap();
    fs::write(bench.store().join("a/b.json"), &done).unwrap();

    let good = serde_json::to_value(committing(1)).unwrap();
    for (n, trapped) in [
        (1, "../x"),
        (2, "a/b"),
        (3, ".."),
        (4, ""),
        (5, "0123456789abcdef\0"),
    ] {
        let mut value = good.clone();
        value["id"] = id(n).to_string().into();
        value["helper"] = trapped.into();
        bench.put_json(&id(n), &value);
    }
    // An AUR install run trapped the same way.
    let mut aur = serde_json::to_value(aur_record(6, 7, Some(8))).unwrap();
    aur["aur"]["install"] = "../x".into();
    bench.put_json(&id(6), &aur);

    // Never listed, so no file is read for them, and never settled.
    assert!(bench.verdicts().is_empty());
    for n in 1..=6 {
        let before = fs::read(bench.record_path(n)).unwrap();
        assert_eq!(bench.settle(n), Err(RecoveryError::Absent));
        assert_eq!(fs::read(bench.record_path(n)).unwrap(), before);
    }
}

/// An action of `journal` under way past its point of no return.
fn committing_entry(journal: &Journal, n: u32) -> Arc<Entry> {
    let entry = journal
        .entry(&id(n), Lane::Root, &Intent::Install(vec![name("vlc")]))
        .unwrap();
    let plan = pacman_like(SimCapabilities::ALL)
        .plan_install(&[name("vlc")], &CancelToken::new())
        .unwrap();
    entry.started(&plan);
    entry.record(&Progress::Accepted(run(n))).unwrap();
    entry.record(&Progress::Cancellable(false)).unwrap();
    entry
}

#[test]
fn another_live_instances_action_is_neither_listed_nor_settled() {
    // The bench's journal opened the folder first.
    let bench = Bench::new("recovery-two-instances");
    let state = StateDir::Sandbox(bench.scratch.path().join("state"));
    let other = Journal::new(state);
    let entry = committing_entry(&other, 1);
    assert_eq!(
        bench.journal.read(&id(1)).unwrap().milestone(),
        Milestone::Committing
    );
    let before = fs::read(bench.record_path(1)).unwrap();

    // While the other lives, its action is under way, not interrupted.
    assert_eq!(
        bench.journal.recovery(&bench.root),
        Err(RecoveryError::HeldElsewhere)
    );
    assert_eq!(bench.settle(1), Err(RecoveryError::HeldElsewhere));
    assert_eq!(
        other.recovery(&bench.root),
        Err(RecoveryError::HeldElsewhere)
    );
    assert_eq!(fs::read(bench.record_path(1)).unwrap(), before);

    // Its own end is written, and the other instance goes.
    entry.ended(&Ok(Ended::default()), false);
    drop(entry);
    drop(other);
    assert_eq!(
        bench.journal.read(&id(1)).unwrap().state(),
        Some(EndState::Done)
    );
    assert!(bench.verdicts().is_empty());
}

#[test]
fn a_refused_recovery_keeps_the_shared_lock() {
    let bench = Bench::new("recovery-keeps-shared");
    let folder = bench.folder();
    let other = Journal::new(StateDir::Sandbox(bench.scratch.path().join("state")));
    other.prune();
    assert_eq!(
        bench.journal.recovery(&bench.root),
        Err(RecoveryError::HeldElsewhere)
    );
    drop(other);
    // Turning it exclusive let the shared lock go: it was taken again.
    assert!(!flock::can_take(
        &folder,
        FlockOperation::NonBlockingLockExclusive
    ));
    assert!(flock::can_take(
        &folder,
        FlockOperation::NonBlockingLockShared
    ));

    // After a recovery, it is shared again, and `recovery/` is free.
    assert!(once_free(|| bench.journal.recovery(&bench.root))
        .unwrap()
        .is_empty());
    assert!(!flock::can_take(
        &folder,
        FlockOperation::NonBlockingLockExclusive
    ));
    assert!(flock::can_take(
        &folder,
        FlockOperation::NonBlockingLockShared
    ));
    assert!(flock::can_take(
        &folder.join(RECOVERY),
        FlockOperation::NonBlockingLockExclusive
    ));
}

/// A copy of this process's descriptor open on `path`, as `fork` makes
/// one: the same open description, so the same `flock`. Called while the
/// descriptor is held open.
fn copy_of(path: &Path) -> OwnedFd {
    for entry in fs::read_dir("/proc/self/fd").unwrap() {
        let entry = entry.unwrap();
        if fs::read_link(entry.path()).is_ok_and(|target| target == path) {
            let raw: RawFd = entry.file_name().to_str().unwrap().parse().unwrap();
            // SAFETY: `raw` is open on `path`, and its owner holds it open
            // until the caller returns; it is only copied here.
            let fd = unsafe { BorrowedFd::borrow_raw(raw) };
            return rustix::io::fcntl_dupfd_cloexec(fd, 0).unwrap();
        }
    }
    panic!("nothing is open on {}", path.display());
}

/// A child forked while `recovery/` is held keeps a copy of its
/// descriptor until its `exec`: once the recovery is over, that copy holds
/// no lock, and the next recovery is not refused.
#[test]
fn a_copy_of_the_recovery_descriptor_holds_nothing_after() {
    let bench = Bench::new("recovery-copy");
    let shared = bench.journal.shared.as_ref().unwrap();
    let path = fs::canonicalize(bench.folder()).unwrap().join(RECOVERY);
    let copy = Arc::new(Mutex::new(None));
    let kept = Arc::clone(&copy);
    *lock(&shared.listed) = Some(Box::new(move || {
        *lock(&kept) = Some(copy_of(&path));
    }));
    assert!(bench.verdicts().is_empty());
    assert!(lock(&copy).is_some());
    assert!(flock::can_take(
        &bench.folder().join(RECOVERY),
        FlockOperation::NonBlockingLockExclusive
    ));
    assert!(bench.verdicts().is_empty());
}

/// The descriptors this process has open on `path`.
fn fds_on(path: &Path) -> Vec<RawFd> {
    fs::read_dir("/proc/self/fd")
        .unwrap()
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let target = fs::read_link(entry.path()).ok()?;
            (target == path).then(|| entry.file_name().to_str()?.parse().ok())?
        })
        .collect()
}

/// What a child forked by another test does to a dropped instance: its copy
/// of the folder's descriptor keeps the shared lock until it is gone, so the
/// recovery is refused meanwhile and goes through right after. Fails if
/// [`once_free`] answers the first refusal instead of waiting for the copy
/// (which is what made `another_live_instances_action_is_neither_listed_nor_settled`
/// fail now and then, in the dev tree and in the release container's second
/// pass alike).
#[test]
fn a_dropped_instances_lock_in_a_forked_childs_copy_goes_with_the_copy() {
    let bench = Bench::new("recovery-forked-copy");
    let path = fs::canonicalize(bench.folder()).unwrap();
    let before = fds_on(&path);
    let other = Journal::new(StateDir::Sandbox(bench.scratch.path().join("state")));
    other.prune();
    let raw = *fds_on(&path)
        .iter()
        .find(|fd| !before.contains(fd))
        .expect("the other instance holds the folder open");
    // SAFETY: `raw` is the other instance's, open until it is dropped below,
    // after the copy is made.
    let copy = rustix::io::fcntl_dupfd_cloexec(unsafe { BorrowedFd::borrow_raw(raw) }, 0).unwrap();
    drop(other);
    let copy_open_for = Duration::from_millis(300);
    let holder = std::thread::spawn(move || {
        std::thread::sleep(copy_open_for);
        drop(copy);
    });
    let started = std::time::Instant::now();
    assert_eq!(
        bench.journal.recovery(&bench.root),
        Err(RecoveryError::HeldElsewhere),
        "the copy holds the dropped instance's lock"
    );
    assert!(bench.verdicts().is_empty());
    assert!(
        started.elapsed() >= copy_open_for / 2,
        "the recovery went through before the copy was gone"
    );
    holder.join().unwrap();
}

#[test]
fn a_recovery_under_way_elsewhere_holds_off_another() {
    let bench = Bench::new("recovery-gate");
    bench.put(&committing(1));
    let held = rustix::fs::open(
        bench.folder().join(RECOVERY).as_path(),
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    );
    // `recovery/` is made by the first recovery.
    assert!(held.is_err());
    assert_eq!(bench.verdicts().len(), 1);
    let held = rustix::fs::open(
        bench.folder().join(RECOVERY).as_path(),
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .unwrap();
    rustix::fs::flock(&held, FlockOperation::NonBlockingLockExclusive).unwrap();
    let before = fs::read(bench.record_path(1)).unwrap();
    assert_eq!(
        bench.journal.recovery(&bench.root),
        Err(RecoveryError::HeldElsewhere)
    );
    assert_eq!(bench.settle(1), Err(RecoveryError::HeldElsewhere));
    assert_eq!(fs::read(bench.record_path(1)).unwrap(), before);
    // Refused before it touched the folder's lock: still shared.
    assert!(!flock::can_take(
        &bench.folder(),
        FlockOperation::NonBlockingLockExclusive
    ));
    drop(held);
    assert_eq!(bench.verdicts().len(), 1);
}

#[test]
fn an_instance_starting_during_a_recovery_waits_then_writes() {
    let bench = Bench::new("recovery-starting");
    let shared = bench.journal.shared.as_ref().unwrap();
    let folder = shared.folder().unwrap();
    let alone = shared.alone(&folder).unwrap();

    let state = StateDir::Sandbox(bench.scratch.path().join("state"));
    let (sender, receiver) = std::sync::mpsc::channel();
    let starting = std::thread::spawn(move || {
        let other = Journal::new(state);
        // Opens the folder: waits for its shared lock.
        other.prune();
        sender.send(()).unwrap();
        let entry = committing_entry(&other, 2);
        entry.ended(&Ok(Ended::default()), false);
    });
    assert_eq!(
        receiver.recv_timeout(Duration::from_millis(300)),
        Err(RecvTimeoutError::Timeout)
    );
    assert!(bench.journal.read(&id(2)).is_none());

    drop(alone);
    receiver.recv_timeout(Duration::from_secs(30)).unwrap();
    starting.join().unwrap();
    assert_eq!(
        bench.journal.read(&id(2)).unwrap().state(),
        Some(EndState::Done)
    );
}

#[test]
fn an_action_of_this_session_starting_meanwhile_is_not_listed() {
    let bench = Bench::new("recovery-listing");
    let shared = bench.journal.shared.as_ref().unwrap();

    // Starts between the listing and the read of the actions under way.
    let journal = bench.journal.clone();
    let started = Arc::new(Mutex::new(None));
    let kept = Arc::clone(&started);
    *lock(&shared.listed) = Some(Box::new(move || {
        *lock(&kept) = Some(committing_entry(&journal, 1));
    }));
    assert!(bench.verdicts().is_empty());
    assert!(lock(&started).is_some());

    // Ends there: its record, read after, says so.
    let entry = committing_entry(&bench.journal, 2);
    let ending = Arc::clone(&entry);
    *lock(&shared.listed) = Some(Box::new(move || {
        ending.ended(&Ok(Ended::default()), false);
    }));
    let found = bench.journal.recovery(&bench.root).unwrap();
    assert!(found.is_empty(), "{found:?}");
    drop(entry);
}

#[test]
fn a_folder_that_cannot_be_listed_is_an_error() {
    if rustix::process::geteuid().is_root() {
        return;
    }
    let bench = Bench::new("recovery-unlisted");
    bench.put(&committing(1));
    // Search without read: each name opens, the listing does not.
    fs::set_permissions(bench.folder(), fs::Permissions::from_mode(0o300)).unwrap();
    let found = bench.journal.recovery(&bench.root);
    fs::set_permissions(bench.folder(), fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(found, Err(RecoveryError::Unlisted));
}

#[test]
fn settling_writes_the_end_in_version_1() {
    let bench = Bench::new("recovery-settle");
    bench.put(&committing(1));
    bench.put(&record(2, Lane::Root, Milestone::Accepted, Some(run(2))));
    bench.put(&record(3, user(), Milestone::Started, None));
    let before = bench.json(1);

    assert_eq!(bench.settle(1), Ok(Settled::Settled));
    let after = bench.json(1);
    assert_eq!(after["version"], 1);
    assert_eq!(after["milestone"], "ended");
    assert_eq!(after["state"], "failed");
    assert_eq!(
        after["failure"],
        serde_json::json!({ "helper": "unsettled" })
    );
    assert_eq!(after["changed"], "unknown");
    assert!(after["endedAt"].as_u64().is_some());
    assert_eq!(after["output"], serde_json::Value::Null);
    // Everything else as it was.
    for field in ["id", "lane", "intent", "startedAt", "helper", "plan"] {
        assert_eq!(after[field], before[field], "{field}");
    }
    let mode = fs::metadata(bench.record_path(1))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);

    // Read back by the journal's own reader, as an end.
    let read = bench.journal.read(&id(1)).unwrap();
    assert_eq!(read.milestone(), Milestone::Ended);
    assert_eq!(read.state(), Some(EndState::Failed));
    assert_eq!(
        read.failure(),
        Some(StoreErrorKind::Helper(HelperFailure::Unsettled))
    );
    assert_eq!(read.changed(), Some(Changed::Unknown));

    // Before the point of no return on the root lane: nothing changed. A
    // user lane's milestone proves nothing.
    assert_eq!(bench.settle(2), Ok(Settled::Settled));
    assert_eq!(bench.json(2)["changed"], "nothing");
    assert_eq!(bench.settle(3), Ok(Settled::Settled));
    assert_eq!(bench.json(3)["changed"], "unknown");

    // A settled record is never listed again.
    assert!(bench.verdicts().is_empty());
}

#[test]
fn settling_writes_the_end_the_evidence_says() {
    use HelperFailure::{Incomplete, Unsettled};
    let refused = |code| {
        to_line(&HelperMessage::Refused(Refusal {
            code,
            detail: Detail::default(),
        }))
    };
    let done = result_line(ResultStatus::Done);
    // The result file's bytes, the unit as seen, and the end it settles to.
    type Case = (Option<Vec<u8>>, Option<UnitSeen>, End);
    let cases: &[Case] = &[
        (Some(done.clone()), None, (EndState::Done, None, None)),
        // A result file wins over a unit.
        (
            Some(done),
            Some(UnitSeen::Active),
            (EndState::Done, None, None),
        ),
        (
            Some(result_line(ResultStatus::DoneWithProblems)),
            None,
            (EndState::DoneWithProblems, None, None),
        ),
        (
            Some(result_line(ResultStatus::Incomplete)),
            None,
            (
                EndState::Failed,
                Some(StoreErrorKind::Helper(Incomplete)),
                Some(Changed::Partial),
            ),
        ),
        (
            Some(refused(RefusalCode::Locked)),
            None,
            (
                EndState::Failed,
                Some(StoreErrorKind::Helper(HelperFailure::Busy)),
                Some(Changed::Nothing),
            ),
        ),
        (
            Some(refused(RefusalCode::Changed)),
            None,
            (
                EndState::Failed,
                Some(StoreErrorKind::StalePlan),
                Some(Changed::Nothing),
            ),
        ),
        (
            None,
            Some(UnitSeen::Gone),
            (
                EndState::Failed,
                Some(StoreErrorKind::Helper(Unsettled)),
                Some(Changed::Unknown),
            ),
        ),
    ];
    let bench = Bench::new("recovery-settle-evidence");
    for (n, (result, unit, want)) in (1..).zip(cases) {
        bench.put(&committing(n));
        if let Some(bytes) = result {
            bench.put_result(&run(n), bytes, 0o644);
        }
        assert_eq!(
            bench.journal.settle(&bench.root, &id(n), *unit),
            Ok(Settled::Settled),
            "{n}"
        );
        let read = bench.journal.read(&id(n)).unwrap();
        assert_eq!(read.milestone(), Milestone::Ended, "{n}");
        let (state, failure, changed) = *want;
        assert_eq!(
            (read.state(), read.failure(), read.changed()),
            (Some(state), failure, changed),
            "{n}"
        );
        let json = bench.json(n);
        assert_eq!(json["version"], 1);
        assert_eq!(json["helper"], run(n).to_string());
    }
    assert_eq!(bench.json(3)["state"], "done_with_problems");
    assert_eq!(
        bench.json(4)["failure"],
        serde_json::json!({ "helper": "incomplete" })
    );
    assert_eq!(bench.json(4)["changed"], "partial");
}

#[test]
fn a_run_still_going_is_never_settled() {
    let bench = Bench::new("recovery-still-running");
    bench.put(&committing(1));
    let before = fs::read(bench.record_path(1)).unwrap();
    assert_eq!(
        bench
            .journal
            .settle(&bench.root, &id(1), Some(UnitSeen::Active)),
        Err(RecoveryError::StillRunning)
    );
    assert_eq!(fs::read(bench.record_path(1)).unwrap(), before);

    // Its result file came: it ended, and is settled as it ended.
    bench.put_result(&run(1), &result_line(ResultStatus::Done), 0o644);
    assert_eq!(
        bench
            .journal
            .settle(&bench.root, &id(1), Some(UnitSeen::Active)),
        Ok(Settled::Settled)
    );
    assert_eq!(
        bench.journal.read(&id(1)).unwrap().state(),
        Some(EndState::Done)
    );
}

/// With no result file, only the unit tells a run still going from one
/// that stopped half way: a settle that was not told about the unit
/// refuses and writes nothing. A result file, readable or not, does not
/// need it, and neither does a record whose run never crossed its point of
/// no return.
#[test]
fn a_run_with_no_result_is_settled_only_once_its_unit_was_looked_at() {
    let bench = Bench::new("recovery-unit-not-seen");
    bench.put(&committing(1));
    let before = fs::read(bench.record_path(1)).unwrap();
    let flushes = bench.journal.folder_flushes();
    assert_eq!(
        bench.journal.settle(&bench.root, &id(1), None),
        Err(RecoveryError::UnitNotSeen)
    );
    assert_eq!(fs::read(bench.record_path(1)).unwrap(), before);
    assert_eq!(bench.journal.folder_flushes(), flushes);
    assert_eq!(bench.verdict_of(1), Some(Verdict::Unknown), "still listed");
    // Looked at and gone: nobody can say.
    assert_eq!(bench.settle(1), Ok(Settled::Settled));
    assert_eq!(
        bench.journal.read(&id(1)).unwrap().changed(),
        Some(Changed::Unknown)
    );

    // No `/run/hyprnux-store` at all is no result file either.
    bench.put(&committing(2));
    fs::remove_dir(bench.store()).unwrap();
    assert_eq!(
        bench.journal.settle(&bench.root, &id(2), None),
        Err(RecoveryError::UnitNotSeen)
    );
    fs::create_dir(bench.store()).unwrap();
    fs::set_permissions(bench.store(), fs::Permissions::from_mode(0o755)).unwrap();

    // A result file says it, whatever the unit.
    bench.put(&committing(3));
    bench.put_result(&run(3), &result_line(ResultStatus::Done), 0o644);
    assert_eq!(
        bench.journal.settle(&bench.root, &id(3), None),
        Ok(Settled::Settled)
    );
    assert_eq!(
        bench.journal.read(&id(3)).unwrap().state(),
        Some(EndState::Done)
    );
    // One the check refuses is never a success, unit or not.
    bench.put(&committing(4));
    bench.put_result(&run(4), &result_line(ResultStatus::Done), 0o600);
    assert_eq!(
        bench.journal.settle(&bench.root, &id(4), None),
        Ok(Settled::Settled)
    );
    assert_eq!(
        bench.journal.read(&id(4)).unwrap().changed(),
        Some(Changed::Unknown)
    );
    // Before the point of no return, no run is read.
    bench.put(&record(5, Lane::Root, Milestone::Accepted, Some(run(5))));
    assert_eq!(
        bench.journal.settle(&bench.root, &id(5), None),
        Ok(Settled::Settled)
    );
    assert_eq!(
        bench.journal.read(&id(5)).unwrap().changed(),
        Some(Changed::Nothing)
    );
}

/// Another holds `transactions/` exclusive past the bound (a recovery that
/// does not end): a journal opening it then answers that the folder is
/// held, within the bound, instead of waiting for the lock for ever.
#[test]
fn a_folder_held_past_the_bound_is_held_elsewhere() {
    let bench = Bench::new("recovery-lock-bound");
    let folder = bench.folder();
    // The bench's journal goes with its shared lock.
    let Bench {
        scratch,
        root,
        journal,
    } = bench;
    drop(journal);
    let held = rustix::fs::open(
        folder.as_path(),
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .unwrap();
    // Free once a child another test forked meanwhile has run its `exec`.
    flock::wait_at_most(
        &held,
        FlockOperation::NonBlockingLockExclusive,
        Duration::from_secs(30),
    )
    .unwrap();

    let journal = Journal::new(StateDir::Sandbox(scratch.path().join("state")));
    let bound = Duration::from_millis(200);
    journal.wait_for_the_lock_at_most(bound);
    let (sender, receiver) = std::sync::mpsc::channel();
    let started = std::time::Instant::now();
    let asking = journal.clone();
    std::thread::spawn(move || {
        let _ = sender.send(asking.recovery(&root).map(|found| found.len()));
    });
    let answer = receiver
        .recv_timeout(Duration::from_secs(30))
        .expect("the opening gives up by itself");
    assert_eq!(answer, Err(RecoveryError::HeldElsewhere));
    assert!(started.elapsed() >= bound, "{:?}", started.elapsed());
    // The other kept its lock.
    assert!(!flock::can_take(
        &folder,
        FlockOperation::NonBlockingLockShared
    ));
}

#[test]
fn an_ended_record_is_left_as_it_is() {
    let bench = Bench::new("recovery-ended");
    bench.put(&ended(1));
    let before = fs::read(bench.record_path(1)).unwrap();
    let flushes = bench.journal.folder_flushes();
    assert_eq!(bench.settle(1), Ok(Settled::AlreadyEnded));
    assert_eq!(fs::read(bench.record_path(1)).unwrap(), before);
    assert_eq!(bench.journal.folder_flushes(), flushes);

    // Settling twice writes once.
    bench.put(&committing(2));
    assert_eq!(bench.settle(2), Ok(Settled::Settled));
    let settled = fs::read(bench.record_path(2)).unwrap();
    let flushes = bench.journal.folder_flushes();
    assert_eq!(bench.settle(2), Ok(Settled::AlreadyEnded));
    assert_eq!(fs::read(bench.record_path(2)).unwrap(), settled);
    assert_eq!(bench.journal.folder_flushes(), flushes);

    // No record of that id.
    assert_eq!(bench.settle(3), Err(RecoveryError::Absent));
}

#[test]
fn this_sessions_actions_are_neither_listed_nor_settled() {
    let bench = Bench::new("recovery-live");
    let entry = bench
        .journal
        .entry(&id(1), Lane::Root, &Intent::Install(vec![name("vlc")]))
        .unwrap();
    let plan = pacman_like(SimCapabilities::ALL)
        .plan_install(&[name("vlc")], &CancelToken::new())
        .unwrap();
    entry.started(&plan);
    assert_eq!(
        bench.journal.read(&id(1)).unwrap().milestone(),
        Milestone::Started
    );
    assert!(bench.verdicts().is_empty());
    assert_eq!(bench.settle(1), Err(RecoveryError::Live));
    assert_eq!(
        bench.journal.read(&id(1)).unwrap().milestone(),
        Milestone::Started
    );
}

#[test]
fn a_refusing_journal_reads_and_settles_nothing() {
    let scratch = Scratch::new("recovery-refuse");
    let root = HelperRoot::sandbox(scratch.path(), rustix::process::geteuid().as_raw()).unwrap();
    let journal = Journal::new(StateDir::Refuse);
    assert_eq!(journal.recovery(&root), Err(RecoveryError::Inactive));
    assert_eq!(
        journal.settle(&root, &id(1), None),
        Err(RecoveryError::Inactive)
    );
}

#[test]
fn the_helper_and_the_app_read_a_result_by_the_same_check() {
    // `RunBase::read_result`, the app's way in, is the helper's own
    // check: a missing file is `None`, a refused one an error.
    let bench = Bench::new("recovery-run-base");
    let base = RunBase::reopen(&bench.root).unwrap();
    assert_eq!(base.read_result(&run(1)), Ok(None));
    let done = result_line(ResultStatus::Done);
    bench.put_result(&run(1), &done, 0o644);
    assert_eq!(base.read_result(&run(1)), Ok(Some(done.clone())));
    bench.put_result(&run(1), &done, 0o640);
    assert!(matches!(
        base.read_result(&run(1)),
        Err(RunDirError::File(path)) if path.ends_with(result_name(&run(1)))
    ));
}
