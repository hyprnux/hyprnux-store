//! The journal on a sandbox state folder: what each milestone writes and
//! when, the bounds, the reader's refusals, and pruning. The engine's side
//! (the point of no return, a refusing seam) is in the engine's tests.

use std::fs;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::Path;
use std::time::Duration;

use super::*;
use crate::backend::sim::fixtures::{name, pacman_like};
use crate::backend::sim::SimCapabilities;
use crate::backend::traits::Installer;
use crate::backend::types::CancelToken;
use crate::planner::job::JobContext;
use crate::planner::HelperFailure;
use crate::test_support::{write_with_time, Scratch};

fn sandbox(scratch: &Scratch) -> StateDir {
    StateDir::Sandbox(scratch.path().join("state"))
}

fn transactions(scratch: &Scratch) -> PathBuf {
    scratch
        .path()
        .join("state")
        .join("hyprnux-store")
        .join(FOLDER)
}

fn id(n: u32) -> ActionId {
    format!("{n:032x}").parse().unwrap()
}

fn helper(n: u32) -> TransactionId {
    format!("{n:016x}").parse().unwrap()
}

fn install_vlc() -> Intent {
    Intent::Install(vec![name("vlc")])
}

fn plan() -> Transaction {
    pacman_like(SimCapabilities::ALL)
        .plan_install(&[name("vlc")], &CancelToken::new())
        .unwrap()
}

/// A root action's entry, started.
fn started(journal: &Journal, n: u32) -> Arc<Entry> {
    let entry = journal.entry(&id(n), Lane::Root, &install_vlc()).unwrap();
    entry.started(&plan());
    entry
}

/// A root action's record and output, written whole.
fn finished(journal: &Journal, n: u32, lines: &[&str]) {
    let entry = started(journal, n);
    let context = JobContext::with_recorder(Arc::new(|_| {}), entry.clone());
    for line in lines {
        context.progress(Progress::Line(line.to_string())).unwrap();
    }
    entry.ended(&Ok(Ended::default()), false);
}

fn ok() -> Result<Ended, StoreError> {
    Ok(Ended::default())
}

/// The record's JSON as written, to change by hand.
fn record_json(scratch: &Scratch, n: u32) -> serde_json::Value {
    let path = transactions(scratch).join(file_name(&id(n), Kind::Record));
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

fn write_record_json(scratch: &Scratch, n: u32, value: &serde_json::Value) {
    let path = transactions(scratch).join(file_name(&id(n), Kind::Record));
    let _ = fs::remove_file(&path);
    fs::write(&path, serde_json::to_vec(value).unwrap()).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
}

/// A report the app was handed, and the record on disk at that moment.
type Seen = (Progress, Option<Record>);

#[test]
fn milestones_are_written_before_the_progress_is_forwarded() {
    let scratch = Scratch::new("journal-milestones");
    let journal = Journal::new(sandbox(&scratch));
    let entry = started(&journal, 1);
    assert_eq!(
        journal.read(&id(1)).unwrap().milestone(),
        Milestone::Started
    );

    let seen: Arc<Mutex<Vec<Seen>>> = Arc::default();
    let sink = {
        let (journal, seen) = (journal.clone(), Arc::clone(&seen));
        Arc::new(move |report: Progress| {
            lock(&seen).push((report, journal.read(&id(1))));
        })
    };
    let context = JobContext::with_recorder(sink, entry.clone());
    context.progress(Progress::Accepted(helper(1))).unwrap();
    let flushes = journal.folder_flushes();
    context.progress(Progress::Cancellable(false)).unwrap();
    // The record, then its folder, were flushed before the report went on.
    assert_eq!(journal.folder_flushes(), flushes + 1);
    context.progress(Progress::Cancellable(true)).unwrap();
    // A second step: its helper is recorded, and the milestone stays.
    context.progress(Progress::Accepted(helper(2))).unwrap();
    let flushes = journal.folder_flushes();
    context.progress(Progress::Cancellable(false)).unwrap();
    // Already on disk with this helper: nothing more to write.
    assert_eq!(journal.folder_flushes(), flushes);

    let seen = lock(&seen).clone();
    let on_disk = |index: usize| {
        let record = seen[index].1.as_ref().unwrap();
        (record.milestone(), record.helper().cloned())
    };
    assert_eq!(seen[0].0, Progress::Accepted(helper(1)));
    assert_eq!(on_disk(0), (Milestone::Accepted, Some(helper(1))));
    assert_eq!(seen[1].0, Progress::Cancellable(false));
    assert_eq!(on_disk(1), (Milestone::Committing, Some(helper(1))));
    assert_eq!(on_disk(3), (Milestone::Committing, Some(helper(2))));

    entry.ended(&ok(), false);
    let record = journal.read(&id(1)).unwrap();
    assert_eq!(record.milestone(), Milestone::Ended);
    assert_eq!(record.state(), Some(EndState::Done));
    assert_eq!(record.failure(), None);
    assert!(record
        .ended_at()
        .is_some_and(|end| end >= record.started_at()));
    assert_eq!(journal.failed_writes(), 0);
}

#[test]
fn a_record_round_trips_and_shows_the_plan_as_text() {
    let scratch = Scratch::new("journal-round-trip");
    let journal = Journal::new(sandbox(&scratch));
    assert!(journal.is_active());
    finished(&journal, 7, &["one", "two"]);

    let reviewed = plan();
    let record = journal.read(&id(7)).unwrap();
    assert_eq!(record.id(), &id(7));
    assert_eq!(record.lane(), Lane::Root);
    assert_eq!(record.intent(), IntentKind::Install);
    assert_eq!(record.changed(), None);
    assert_eq!(
        record.output(),
        Some(OutputSize {
            lines: 2,
            bytes: 24,
            truncated: false
        })
    );
    let shown = record.plan();
    assert_eq!(shown.source(), reviewed.source());
    let fingerprint = shown.fingerprint();
    assert_eq!(fingerprint, reviewed.fingerprint().to_hex());
    assert_eq!(fingerprint.len(), 64);
    assert!(fingerprint.starts_with(&reviewed.fingerprint().short_hex()));
    assert_eq!(shown, &TransactionRecord::of(&reviewed));
    assert_eq!(shown.changes()[0].name, name("vlc"));
    assert!(shown.replacements().is_empty() && shown.warnings().is_empty());
    let step = &shown.steps()[0];
    assert_eq!(step.privilege, StepPrivilege::Root);
    assert_eq!(step.command, reviewed.steps()[0].display_for_reading());
    assert_eq!(step.details, reviewed.steps()[0].details());

    assert_eq!(journal.records(), vec![record]);
    assert_eq!(
        journal.output(&id(7)).unwrap(),
        Output {
            lines: vec!["one".into(), "two".into()],
            truncated: false
        }
    );
    // Both files are closed to others.
    for kind in [Kind::Record, Kind::Output] {
        let path = transactions(&scratch).join(file_name(&id(7), kind));
        assert_eq!(
            fs::metadata(path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    let folder = fs::symlink_metadata(transactions(&scratch)).unwrap();
    assert!(folder.is_dir());
    assert_eq!(folder.permissions().mode() & 0o777, 0o700);
}

#[test]
fn a_lane_reads_back_as_its_word() {
    for (lane, word) in [
        (Lane::Root, "\"root\""),
        (Lane::User(SourceId::Flatpak), "\"user:flatpak\""),
    ] {
        let mut out = Vec::new();
        lane_word::serialize(&lane, &mut serde_json::Serializer::new(&mut out)).unwrap();
        assert_eq!(String::from_utf8(out).unwrap(), word);
        let back = lane_word::deserialize(&mut serde_json::Deserializer::from_str(word)).unwrap();
        assert_eq!(back, lane);
    }
    for bad in ["\"user:\"", "\"user:nope\"", "\"Root\"", "\"user\""] {
        assert!(lane_word::deserialize(&mut serde_json::Deserializer::from_str(bad)).is_err());
    }
}

#[test]
fn the_end_says_what_changed() {
    use StoreErrorKind as K;
    let failed =
        |error: StoreError, crossed, cancel_asked| ending(&Err(error), crossed, cancel_asked);
    assert_eq!(ending(&ok(), true, false), (EndState::Done, None, None));
    assert_eq!(
        ending(
            &Ok(Ended {
                problems: true,
                ..Ended::default()
            }),
            true,
            false
        ),
        (EndState::DoneWithProblems, None, None)
    );
    assert_eq!(
        failed(StoreError::Cancelled, false, true),
        (
            EndState::Cancelled,
            Some(K::Cancelled),
            Some(Changed::Nothing)
        )
    );
    assert_eq!(
        failed(StoreError::Cancelled, true, true),
        (
            EndState::Cancelled,
            Some(K::Cancelled),
            Some(Changed::Partial)
        )
    );
    assert_eq!(
        failed(StoreError::NotRecorded, false, false),
        (
            EndState::Cancelled,
            Some(K::NotRecorded),
            Some(Changed::Nothing)
        )
    );
    assert_eq!(
        failed(StoreError::JobLost, true, false),
        (EndState::Failed, Some(K::JobLost), Some(Changed::Unknown))
    );
    assert_eq!(
        failed(StoreError::JobLost, false, false),
        (EndState::Failed, Some(K::JobLost), Some(Changed::Nothing))
    );
    // Past the point of no return, the root helper said how far it went.
    let helper = |failure| failed(StoreError::Helper(failure), true, false);
    assert_eq!(
        helper(HelperFailure::Incomplete),
        (
            EndState::Failed,
            Some(K::Helper(HelperFailure::Incomplete)),
            Some(Changed::Partial)
        )
    );
    assert_eq!(
        helper(HelperFailure::Unsettled),
        (
            EndState::Failed,
            Some(K::Helper(HelperFailure::Unsettled)),
            Some(Changed::Unknown)
        )
    );
    for failure in [
        HelperFailure::Failed,
        HelperFailure::Busy,
        HelperFailure::Protocol,
        HelperFailure::KeyringNeeded,
    ] {
        assert_eq!(
            helper(failure),
            (
                EndState::Failed,
                Some(K::Helper(failure)),
                Some(Changed::Nothing)
            ),
            "{failure:?}"
        );
    }
    assert_eq!(
        failed(StoreError::StalePlan, true, false).2,
        Some(Changed::Nothing)
    );
    assert_eq!(
        failed(StoreError::Helper(HelperFailure::Incomplete), false, false).2,
        Some(Changed::Nothing)
    );
}

#[test]
fn a_lost_thread_ends_its_record_lost() {
    let scratch = Scratch::new("journal-lost");
    let journal = Journal::new(sandbox(&scratch));
    drop(started(&journal, 3));
    let record = journal.read(&id(3)).unwrap();
    assert_eq!(record.state(), Some(EndState::Failed));
    assert_eq!(record.failure(), Some(StoreErrorKind::JobLost));
    assert_eq!(record.changed(), Some(Changed::Nothing));
    // An entry that never started leaves nothing.
    drop(journal.entry(&id(4), Lane::Root, &install_vlc()));
    assert_eq!(journal.read(&id(4)), None);
    assert!(lock(&journal.shared.as_ref().unwrap().live).is_empty());
}

#[test]
fn output_past_the_cap_is_cut_with_one_mark() {
    let scratch = Scratch::new("journal-output-cap");
    let journal = Journal::new(sandbox(&scratch));
    let entry = started(&journal, 1);
    let context = JobContext::with_recorder(Arc::new(|_| {}), entry.clone());
    let line = "x".repeat(64 * 1024);
    // More than the cap: the job's own cut comes after the journal's.
    for _ in 0..70 {
        context.progress(Progress::Line(line.clone())).unwrap();
    }
    entry.ended(&ok(), false);

    let path = transactions(&scratch).join(file_name(&id(1), Kind::Output));
    let bytes = fs::read(path).unwrap();
    assert!(bytes.len() <= OUTPUT_MAX, "{}", bytes.len());
    assert!(bytes.ends_with(TRUNCATED_LINE));
    let marks = bytes
        .split(|byte| *byte == b'\n')
        .filter(|line| *line == &TRUNCATED_LINE[..TRUNCATED_LINE.len() - 1])
        .count();
    assert_eq!(marks, 1);

    let output = journal.output(&id(1)).unwrap();
    assert!(output.truncated);
    let size = journal.read(&id(1)).unwrap().output().unwrap();
    assert!(size.truncated);
    assert_eq!(size.bytes, bytes.len() as u64);
    assert_eq!(size.lines, output.lines.len() as u64);
    assert!(size.lines > 0 && size.lines < 70);

    // The job's cut alone is marked too.
    let mut buffer = OutputBuffer::default();
    buffer.push("a");
    buffer.truncated = true;
    buffer.push("b");
    let (bytes, size) = buffer.finish();
    assert_eq!(bytes, b"{\"t\":\"a\"}\n{\"truncated\":true}\n");
    assert_eq!((size.lines, size.truncated), (1, true));
}

#[test]
fn an_output_line_is_cleaned_again_on_read() {
    let scratch = Scratch::new("journal-output-clean");
    let journal = Journal::new(sandbox(&scratch));
    finished(&journal, 1, &["kept"]);
    let path = transactions(&scratch).join(file_name(&id(1), Kind::Output));
    let rewrite = |bytes: &[u8]| {
        fs::remove_file(&path).unwrap();
        fs::write(&path, bytes).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    };

    rewrite(b"{\"t\":\"\\u001b[31mred\\u001b[0m\\u0007\"}\n{\"truncated\":true}\n");
    assert_eq!(
        journal.output(&id(1)).unwrap(),
        Output {
            lines: vec!["red".into()],
            truncated: true
        }
    );
    // A line after the mark, an unknown field, both or neither: absent.
    for bad in [
        &b"{\"truncated\":true}\n{\"t\":\"late\"}\n"[..],
        b"{\"t\":\"a\",\"x\":1}\n",
        b"{\"t\":\"a\",\"truncated\":true}\n",
        b"{}\n",
        b"not json\n",
    ] {
        rewrite(bad);
        assert_eq!(
            journal.output(&id(1)),
            None,
            "{}",
            String::from_utf8_lossy(bad)
        );
    }
}

#[test]
fn a_record_is_never_read_through_a_link_or_from_another_owner() {
    let scratch = Scratch::new("journal-link");
    let journal = Journal::new(sandbox(&scratch));
    finished(&journal, 1, &["line"]);
    assert!(journal.read(&id(1)).is_some());
    let folder = transactions(&scratch);

    // Each file moved out and linked back: a link reads as absent.
    for kind in [Kind::Record, Kind::Output] {
        let path = folder.join(file_name(&id(1), kind));
        let outside = scratch.path().join(file_name(&id(1), kind));
        fs::rename(&path, &outside).unwrap();
        symlink(&outside, &path).unwrap();
    }
    assert_eq!(journal.read(&id(1)), None);
    assert_eq!(journal.output(&id(1)), None);
    assert!(journal.records().is_empty());

    // Moved back, it reads; open to others, or a fifo, it does not.
    for kind in [Kind::Record, Kind::Output] {
        let path = folder.join(file_name(&id(1), kind));
        fs::remove_file(&path).unwrap();
        fs::rename(scratch.path().join(file_name(&id(1), kind)), &path).unwrap();
    }
    assert!(journal.read(&id(1)).is_some() && journal.output(&id(1)).is_some());
    let record = folder.join(file_name(&id(1), Kind::Record));
    fs::set_permissions(&record, fs::Permissions::from_mode(0o640)).unwrap();
    assert_eq!(journal.read(&id(1)), None);
    fs::remove_file(&record).unwrap();
    rustix::fs::mknodat(
        rustix::fs::CWD,
        record.as_path(),
        FileType::Fifo,
        Mode::from_raw_mode(0o600),
        0,
    )
    .unwrap();
    assert_eq!(journal.read(&id(1)), None);

    // Another owner (chown needs root: the owner expected is changed
    // instead, the same check).
    finished(&journal, 2, &[]);
    assert!(journal.read(&id(2)).is_some());
    let uid = rustix::process::geteuid().as_raw();
    journal.expect_owner(uid.wrapping_add(1));
    assert_eq!(journal.read(&id(2)), None);
    assert_eq!(journal.output(&id(2)), None);
}

#[test]
fn an_oversized_or_unknown_field_record_is_absent() {
    let scratch = Scratch::new("journal-oversized");
    let journal = Journal::new(sandbox(&scratch));
    finished(&journal, 1, &[]);
    let good = record_json(&scratch, 1);
    let path = transactions(&scratch).join(file_name(&id(1), Kind::Record));

    // Padded to the cap exactly it reads; one byte more, it does not.
    let mut bytes = serde_json::to_vec(&good).unwrap();
    bytes.resize(RECORD_MAX, b' ');
    fs::write(&path, &bytes).unwrap();
    assert!(journal.read(&id(1)).is_some());
    bytes.push(b' ');
    fs::write(&path, &bytes).unwrap();
    assert_eq!(journal.read(&id(1)), None);

    let changed = |edit: &dyn Fn(&mut serde_json::Value)| {
        let mut value = good.clone();
        edit(&mut value);
        write_record_json(&scratch, 1, &value);
        journal.read(&id(1))
    };
    assert!(changed(&|_| {}).is_some());
    assert_eq!(changed(&|value| value["extra"] = 1.into()), None);
    assert_eq!(
        changed(&|value| value["plan"]["steps"][0]["extra"] = 1.into()),
        None
    );
    assert_eq!(changed(&|value| value["version"] = 2.into()), None);
    assert_eq!(changed(&|value| value["lane"] = "admin".into()), None);
    // A control character in the plan's text.
    assert_eq!(
        changed(&|value| value["plan"]["steps"][0]["command"] = "pacman\u{1b}[2J".into()),
        None
    );
    // A record too large is never written either: the write fails.
    assert!(matches!(
        journal.shared.as_ref().unwrap().write(
            &id(9),
            Kind::Record,
            Milestone::Started,
            &vec![b' '; RECORD_MAX + 1]
        ),
        Err(WriteError::TooLarge)
    ));
}

#[test]
fn a_record_whose_id_differs_from_its_name_is_absent() {
    let scratch = Scratch::new("journal-id");
    let journal = Journal::new(sandbox(&scratch));
    finished(&journal, 1, &[]);
    let mut value = record_json(&scratch, 1);
    value["id"] = id(2).to_string().into();
    write_record_json(&scratch, 1, &value);
    assert_eq!(journal.read(&id(1)), None);
    // Under its own name, the same record reads.
    write_record_json(&scratch, 2, &value);
    assert_eq!(journal.read(&id(2)).unwrap().id(), &id(2));
    // A name that is no action id is never looked at.
    assert_eq!(parse_name("../x.json"), None);
    assert_eq!(parse_name(&format!("{}.json", "A".repeat(32))), None);
    assert_eq!(
        parse_name(&format!("{}.out", id(3))),
        Some((id(3), Kind::Output))
    );
}

#[test]
fn a_bad_helper_id_is_refused() {
    let scratch = Scratch::new("journal-helper");
    let journal = Journal::new(sandbox(&scratch));
    finished(&journal, 1, &[]);
    let good = record_json(&scratch, 1);
    for (given, reads) in [
        (serde_json::Value::from(helper(5).to_string()), true),
        (serde_json::Value::Null, true),
        ("../../etc".into(), false),
        ("ABCDEF0123456789".into(), false),
        ("0123".into(), false),
        ("0123456789abcdef/x".into(), false),
        (7.into(), false),
    ] {
        let mut value = good.clone();
        value["helper"] = given.clone();
        write_record_json(&scratch, 1, &value);
        let read = journal.read(&id(1));
        assert_eq!(read.is_some(), reads, "{given}");
        if let Some(record) = read {
            assert_eq!(
                record.helper().map(ToString::to_string),
                given.as_str().map(String::from)
            );
        }
    }
}

#[test]
fn a_failed_write_is_counted_and_the_report_goes_on() {
    let scratch = Scratch::new("journal-failed");
    let journal = Journal::new(sandbox(&scratch));
    journal.refuse_writes(&[
        Milestone::Started,
        Milestone::Accepted,
        Milestone::Committing,
        Milestone::Ended,
    ]);
    // A step that runs as the user: committing does not hold it.
    let entry = journal
        .entry(&id(1), Lane::User(SourceId::Flatpak), &install_vlc())
        .unwrap();
    entry.started(&plan());
    let forwarded: Arc<Mutex<Vec<Progress>>> = Arc::default();
    let sink = {
        let forwarded = Arc::clone(&forwarded);
        Arc::new(move |report: Progress| lock(&forwarded).push(report))
    };
    let context = JobContext::with_recorder(sink, entry.clone());
    context.progress(Progress::Accepted(helper(1))).unwrap();
    context.progress(Progress::Cancellable(false)).unwrap();
    entry.ended(&ok(), false);
    assert_eq!(lock(&forwarded).len(), 2);
    // Started, accepted, committing, the output and the end.
    assert_eq!(journal.failed_writes(), 5);
    assert_eq!(journal.read(&id(1)), None);

    // On the root lane, only committing holds the step, and nothing is
    // forwarded then.
    let entry = started(&journal, 2);
    let context = JobContext::with_recorder(
        {
            let forwarded = Arc::clone(&forwarded);
            Arc::new(move |report: Progress| lock(&forwarded).push(report))
        },
        entry.clone(),
    );
    context.progress(Progress::Accepted(helper(2))).unwrap();
    assert!(matches!(
        context.progress(Progress::Cancellable(false)),
        Err(StoreError::NotRecorded)
    ));
    assert_eq!(lock(&forwarded).len(), 3);
    // Never critical: a cancel still reaches it.
    assert!(context.cancel_fd().is_some());
}

/// Another holds the folder exclusive past the bound (a recovery that
/// does not end): the opening gives up within the bound instead of waiting
/// for ever, nothing is written, and the root step is held before its
/// point of no return. Once the folder is free, the next write opens it.
#[test]
fn a_folder_held_past_the_bound_is_given_up_and_holds_the_root_step() {
    let scratch = Scratch::new("journal-lock-bound");
    // Makes the folder; dropped, the journal lets its lock go, once a
    // child another test forked meanwhile has run its `exec`.
    Journal::new(sandbox(&scratch)).prune();
    let held = File::open(transactions(&scratch)).unwrap();
    flock::wait_at_most(
        &held,
        FlockOperation::NonBlockingLockExclusive,
        Duration::from_secs(30),
    )
    .unwrap();

    let journal = Journal::new(sandbox(&scratch));
    let bound = Duration::from_millis(200);
    journal.wait_for_the_lock_at_most(bound);
    let shared = Arc::clone(journal.shared.as_ref().unwrap());
    let (sender, receiver) = std::sync::mpsc::channel();
    let asked = std::time::Instant::now();
    std::thread::spawn(move || {
        let answer = shared.folder().map(|_| ());
        let _ = sender.send(matches!(
            answer,
            Err(WriteError::Lock(FlockError::TimedOut(waited))) if waited == bound
        ));
    });
    let timed_out = receiver
        .recv_timeout(Duration::from_secs(30))
        .expect("the opening gives up by itself");
    assert!(timed_out, "the bound's own error");
    assert!(asked.elapsed() >= bound, "{:?}", asked.elapsed());

    // Each write waits the bound and fails: counted, and the `committing`
    // one holds the step.
    let entry = started(&journal, 1);
    let context = JobContext::with_recorder(Arc::new(|_| {}), entry.clone());
    context.progress(Progress::Accepted(helper(1))).unwrap();
    assert!(matches!(
        context.progress(Progress::Cancellable(false)),
        Err(StoreError::NotRecorded)
    ));
    assert_eq!(journal.failed_writes(), 3);
    assert!(journal.read(&id(1)).is_none());

    // Free again: the folder is opened and the record written. Let go
    // explicitly, as a forked child may hold a copy of `held` (crate::flock).
    flock::unlock(&held);
    drop(held);
    context.progress(Progress::Accepted(helper(1))).unwrap();
    let record = journal.read(&id(1)).unwrap();
    assert_eq!(record.milestone(), Milestone::Accepted);
    assert_eq!(journal.failed_writes(), 3);
}

#[test]
fn a_refused_committing_write_leaves_the_milestone_where_it_was() {
    let scratch = Scratch::new("journal-committing-refused");
    let journal = Journal::new(sandbox(&scratch));
    let entry = started(&journal, 1);
    let context = JobContext::with_recorder(Arc::new(|_| {}), entry.clone());
    context.progress(Progress::Accepted(helper(1))).unwrap();
    journal.refuse_writes(&[Milestone::Committing]);
    assert!(matches!(
        context.progress(Progress::Cancellable(false)),
        Err(StoreError::NotRecorded)
    ));

    // The disk has room again: the next write of the record says how far
    // the action truly got, never `committing`.
    lock(&journal.shared.as_ref().unwrap().refused).clear();
    context.progress(Progress::Accepted(helper(1))).unwrap();
    let record = journal.read(&id(1)).unwrap();
    assert_eq!(
        (record.milestone(), record.helper()),
        (Milestone::Accepted, Some(&helper(1)))
    );

    // Its end: nothing was changed.
    entry.ended(&Err(StoreError::NotRecorded), false);
    let record = journal.read(&id(1)).unwrap();
    assert_eq!(record.milestone(), Milestone::Ended);
    assert_eq!(record.state(), Some(EndState::Cancelled));
    assert_eq!(record.failure(), Some(StoreErrorKind::NotRecorded));
    assert_eq!(record.changed(), Some(Changed::Nothing));

    // A step that runs as the user goes on past its refused write: its
    // record says it got that far.
    let user = journal
        .entry(&id(2), Lane::User(SourceId::Flatpak), &install_vlc())
        .unwrap();
    user.started(&plan());
    let context = JobContext::with_recorder(Arc::new(|_| {}), user.clone());
    journal.refuse_writes(&[Milestone::Committing]);
    context.progress(Progress::Cancellable(false)).unwrap();
    assert_eq!(
        user.lock().record.as_ref().unwrap().milestone(),
        Milestone::Committing
    );
}

/// A plan that changed after a Flatpak install's download only (its point of
/// no return guards nothing installed) is recorded as the engine ends it: a
/// plan to review again that changed nothing. Past a step that ended, or on
/// any other lane, it is the failure it always was.
#[test]
fn a_plan_that_changed_after_the_download_alone_changed_nothing() {
    let scratch = Scratch::new("journal-flatpak-download");
    let journal = Journal::new(sandbox(&scratch));
    let changed = |n: u32, lane: Lane, reports: &[Progress]| {
        let entry = journal.entry(&id(n), lane, &install_vlc()).unwrap();
        entry.started(&plan());
        let context = JobContext::with_recorder(Arc::new(|_| {}), entry.clone());
        for report in reports {
            context.progress(report.clone()).unwrap();
        }
        entry.ended(&Err(StoreError::PlanChanged(Box::new(plan()))), false);
        let record = journal.read(&id(n)).unwrap();
        assert_eq!(record.state(), Some(EndState::Failed));
        assert_eq!(record.failure(), Some(StoreErrorKind::PlanChanged));
        record.changed()
    };
    let flatpak = Lane::User(SourceId::Flatpak);
    let download = [
        Progress::Step { done: 0, total: 2 },
        Progress::Cancellable(false),
    ];
    assert_eq!(changed(1, flatpak, &download), Some(Changed::Nothing));
    // A step ended, then the plan changed: something was applied.
    let after_a_step = [
        Progress::Step { done: 0, total: 2 },
        Progress::Cancellable(false),
        Progress::Cancellable(true),
        Progress::Step { done: 1, total: 2 },
        Progress::Cancellable(false),
    ];
    assert_eq!(changed(2, flatpak, &after_a_step), Some(Changed::Unknown));
    // The root lane's crossing is a real one.
    assert_eq!(
        changed(3, Lane::Root, &[Progress::Cancellable(false)]),
        Some(Changed::Unknown)
    );
}

#[test]
fn pruning_keeps_200_records_90_days_64_mib() {
    let scratch = Scratch::new("journal-prune");
    let journal = Journal::new(sandbox(&scratch));
    journal.prune();
    let folder = transactions(&scratch);
    let now = now();
    let day = 24 * 60 * 60;
    let make = |n: u32, secs: u64, size: u64| {
        write_with_time(
            &folder.join(file_name(&id(n), Kind::Record)),
            b"{}",
            secs,
            0,
        );
        let out = File::create(folder.join(file_name(&id(n), Kind::Output))).unwrap();
        // Sparse: the size counts, the disk is not used.
        out.set_len(size).unwrap();
        out.set_modified(UNIX_EPOCH + Duration::from_secs(secs))
            .unwrap();
    };
    let present = |n: u32| folder.join(file_name(&id(n), Kind::Record)).exists();

    // 205 actions, one a minute: the 5 oldest go.
    for n in 0..205 {
        make(n, now - 205 * 60 + u64::from(n) * 60, 0);
    }
    journal.prune();
    assert!((0..5).all(|n| !present(n)));
    assert!((5..205).all(present));
    assert!(!folder.join(file_name(&id(0), Kind::Output)).exists());

    // Older than 90 days: gone, unless it is running now.
    for n in 5..205 {
        fs::remove_file(folder.join(file_name(&id(n), Kind::Record))).unwrap();
        fs::remove_file(folder.join(file_name(&id(n), Kind::Output))).unwrap();
    }
    make(300, now - 91 * day, 0);
    make(301, now - 89 * day, 0);
    make(302, now - 100 * day, 0);
    let running = journal.entry(&id(302), Lane::Root, &install_vlc()).unwrap();
    journal.prune();
    assert_eq!(
        (present(300), present(301), present(302)),
        (false, true, true)
    );
    drop(running);

    // 64 MiB in all: the newest that fit stay.
    fs::remove_file(folder.join(file_name(&id(301), Kind::Record))).unwrap();
    fs::remove_file(folder.join(file_name(&id(301), Kind::Output))).unwrap();
    fs::remove_file(folder.join(file_name(&id(302), Kind::Record))).unwrap();
    fs::remove_file(folder.join(file_name(&id(302), Kind::Output))).unwrap();
    let mib = 1024 * 1024;
    for n in 0..4 {
        make(400 + n, now - 100 + u64::from(n), 20 * mib);
    }
    journal.prune();
    assert_eq!(
        (400..404).map(present).collect::<Vec<_>>(),
        [false, true, true, true]
    );

    // An action's end prunes: a fourth 20 MiB action pushes the oldest out.
    finished(&journal, 500, &[]);
    let out = File::options()
        .write(true)
        .open(folder.join(file_name(&id(500), Kind::Output)))
        .unwrap();
    out.set_len(20 * mib).unwrap();
    drop(out);
    finished(&journal, 501, &[]);
    assert_eq!(
        (401..404).map(present).collect::<Vec<_>>(),
        [false, true, true]
    );
    assert!(present(500) && present(501));

    // So does a journal's first look at its folder, before anything else.
    make(600, now - 91 * day, 0);
    let fresh = Journal::new(sandbox(&scratch));
    assert!(fresh.read(&id(600)).is_none());
    assert!(!folder.join(file_name(&id(600), Kind::Output)).exists());
}

#[test]
fn pruning_never_touches_another_name_or_follows_a_link() {
    let scratch = Scratch::new("journal-prune-names");
    let journal = Journal::new(sandbox(&scratch));
    journal.prune();
    let folder = transactions(&scratch);
    let old = now() - 100 * 24 * 60 * 60;
    let record = file_name(&id(1), Kind::Record);

    // Old files of other names, and a folder named like a record.
    let others = [
        "notes.txt".to_string(),
        format!("{}.json", "A".repeat(32)),
        format!("{record}.bak"),
        ".notes.txt.tmp-1".to_string(),
        temp_name(&record),
    ];
    for other in &others {
        write_with_time(&folder.join(other), b"keep", old, 0);
    }
    let named_folder = folder.join(file_name(&id(2), Kind::Record));
    fs::create_dir(&named_folder).unwrap();
    fs::write(named_folder.join("inside"), b"keep").unwrap();
    // A temporary file another process left.
    let stale = format!(".{record}.tmp-1");
    write_with_time(&folder.join(&stale), b"half", old, 0);
    // An old record that is a link to a file outside.
    let outside = scratch.path().join("outside.json");
    fs::write(&outside, b"keep").unwrap();
    symlink(&outside, folder.join(&record)).unwrap();
    rustix::fs::utimensat(
        rustix::fs::CWD,
        folder.join(&record).as_path(),
        &rustix::fs::Timestamps {
            last_access: rustix::fs::Timespec {
                tv_sec: old as i64,
                tv_nsec: 0,
            },
            last_modification: rustix::fs::Timespec {
                tv_sec: old as i64,
                tv_nsec: 0,
            },
        },
        AtFlags::SYMLINK_NOFOLLOW,
    )
    .unwrap();

    journal.prune();
    // The link is gone, never what it named.
    assert!(fs::symlink_metadata(folder.join(&record)).is_err());
    assert_eq!(fs::read(&outside).unwrap(), b"keep");
    assert!(!folder.join(&stale).exists());
    for other in &others {
        assert!(folder.join(other).exists(), "{other}");
    }
    // A folder is not a file: unlinkat leaves it and what it holds.
    assert!(named_folder.join("inside").exists());
}

#[test]
fn xdg_state_home_relative_is_ignored() {
    use hyprnux_appearance::xdg::{base_dir, STATE_HOME_SUFFIX};
    let home = Path::new("/home/someone");
    assert_eq!(
        base_dir(
            Some(Path::new("relative/state")),
            Some(home),
            STATE_HOME_SUFFIX
        ),
        Some(home.join(".local/state"))
    );
    assert_eq!(
        base_dir(Some(Path::new("/abs/state")), Some(home), STATE_HOME_SUFFIX),
        Some(PathBuf::from("/abs/state"))
    );

    // A relative base is refused, and nothing is made where it points.
    let relative = format!("journal-relative-{}", std::process::id());
    let journal = Journal::new(StateDir::Sandbox(PathBuf::from(&relative)));
    let entry = started(&journal, 1);
    entry.ended(&ok(), false);
    assert!(!Path::new(&relative).exists());
    assert!(journal.read(&id(1)).is_none());
    assert_eq!(journal.failed_writes(), 3);
}

#[test]
fn a_refusing_journal_keeps_nothing() {
    let journal = Journal::new(StateDir::Refuse);
    assert!(!journal.is_active());
    assert!(journal.entry(&id(1), Lane::Root, &install_vlc()).is_none());
    journal.prune();
    assert_eq!(journal.read(&id(1)), None);
    assert_eq!(journal.output(&id(1)), None);
    assert!(journal.records().is_empty());
    assert_eq!(journal.failed_writes(), 0);
}

#[test]
fn the_stale_temporary_files_are_ours_of_another_process() {
    let record = file_name(&id(1), Kind::Record);
    assert!(stale_temp(&format!(".{record}.tmp-1")));
    assert!(!stale_temp(&temp_name(&record)));
    assert!(!stale_temp(".notes.txt.tmp-1"));
    assert!(!stale_temp(&format!(".{record}.tmp-")));
    assert!(!stale_temp(&record));
}

/// Set in a child of this test binary: which flush of the committing write
/// its seccomp filter fails, `file` or `folder`.
const FLUSH_CHILD_VAR: &str = "HYPRNUX_STORE_TEST_FAILED_FLUSH";

/// The child's work is three writes: past this it is stuck, and the test
/// fails instead of hanging.
const FLUSH_CHILD_DEADLINE: rustix::event::Timespec = rustix::event::Timespec {
    tv_sec: 60,
    tv_nsec: 0,
};

/// Makes the kernel fail `fsync` and `fdatasync` of descriptor `fd` with
/// `EIO` on this thread, from now on; every other call goes through. A
/// kernel or sandbox that refuses the filter fails the test.
fn fail_flushes_of(fd: i32) {
    use seccompiler::{
        BpfProgram, SeccompAction, SeccompCmpArgLen, SeccompCmpOp, SeccompCondition, SeccompFilter,
        SeccompRule, TargetArch,
    };
    let of_fd = || {
        let fd = u64::try_from(fd).unwrap();
        SeccompRule::new(vec![SeccompCondition::new(
            0,
            SeccompCmpArgLen::Dword,
            SeccompCmpOp::Eq,
            fd,
        )
        .unwrap()])
        .unwrap()
    };
    let filter = SeccompFilter::new(
        BTreeMap::from([
            (libc::SYS_fsync, vec![of_fd()]),
            (libc::SYS_fdatasync, vec![of_fd()]),
        ]),
        SeccompAction::Allow,
        SeccompAction::Errno(libc::EIO as u32),
        TargetArch::try_from(std::env::consts::ARCH).expect("an architecture seccompiler knows"),
    )
    .unwrap();
    let program: BpfProgram = filter.try_into().unwrap();
    seccompiler::apply_filter(&program).expect("the seccomp filter is installed");
}

/// The child: a root action's committing write, with the flush named by
/// [`FLUSH_CHILD_VAR`] failed by the kernel. Does nothing in the parent's
/// run.
#[test]
fn failed_flush_child() {
    let Some(which) = std::env::var_os(FLUSH_CHILD_VAR) else {
        return;
    };
    let scratch = Scratch::new("journal-failed-flush");
    let journal = Journal::new(sandbox(&scratch));
    // The folder is open and the record written, both flushed.
    let entry = started(&journal, 1);
    let forwarded: Arc<Mutex<Vec<Progress>>> = Arc::default();
    let sink = {
        let forwarded = Arc::clone(&forwarded);
        Arc::new(move |report: Progress| lock(&forwarded).push(report))
    };
    let context = JobContext::with_recorder(sink, entry.clone());
    context.progress(Progress::Accepted(helper(1))).unwrap();

    let shared = journal.shared.as_ref().unwrap();
    let folder = shared.folder().unwrap();
    let (fd, path) = match which.to_str().unwrap() {
        "folder" => (folder.fd.as_raw_fd(), folder.path.clone()),
        "file" => {
            // The temporary file is the next descriptor this thread opens:
            // the lowest free one.
            let probe = File::open("/dev/null").unwrap();
            let fd = probe.as_raw_fd();
            drop(probe);
            (fd, folder.path.join(file_name(&id(1), Kind::Record)))
        }
        other => panic!("{other}"),
    };
    fail_flushes_of(fd);

    // The step is held and nothing goes on.
    assert!(matches!(
        context.progress(Progress::Cancellable(false)),
        Err(StoreError::NotRecorded)
    ));
    assert_eq!(*lock(&forwarded), [Progress::Accepted(helper(1))]);
    // The write failed on that flush, and on no other.
    match shared.write(&id(1), Kind::Record, Milestone::Committing, b"{}\n") {
        Err(WriteError::Folder(PrivateDirError::Io {
            what: "flush",
            path: failed,
            source,
        })) => {
            assert_eq!(failed, path);
            assert_eq!(source.raw_os_error(), Some(libc::EIO));
        }
        other => panic!("{other:?}"),
    }
    println!("the {} flush failed the write", which.to_str().unwrap());
}

/// Runs [`failed_flush_child`] in a child of this test binary, the flush
/// `which` failed by its seccomp filter; its stdout and stderr.
fn run_failed_flush_child(which: &str) -> String {
    use rustix::event::{poll, PollFd, PollFlags};
    use rustix::process::{pidfd_open, Pid, PidfdFlags};
    use std::process::{Command, Stdio};

    // This test binary again, running only the child above.
    #[allow(clippy::disallowed_methods)]
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "planner::journal::tests::failed_flush_child",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(FLUSH_CHILD_VAR, which)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let pidfd = pidfd_open(Pid::from_child(&child), PidfdFlags::empty()).unwrap();
    let ended = poll(
        &mut [PollFd::new(&pidfd, PollFlags::IN)],
        Some(&FLUSH_CHILD_DEADLINE),
    )
    .unwrap();
    if ended == 0 {
        let _ = child.kill();
    }
    let output = child.wait_with_output().unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(ended == 1, "the child is stuck: {text}");
    assert!(
        output.status.success() && text.contains("1 passed"),
        "{text}"
    );
    text
}

/// The kernel sees the record's own flush on the committing path: with
/// that one `fsync` failed, the write fails. Without the call it would
/// succeed.
#[test]
fn the_committing_write_flushes_its_file() {
    let text = run_failed_flush_child("file");
    assert!(text.contains("the file flush failed the write"), "{text}");
}

/// The kernel sees the folder's flush after the rename on the committing
/// path: with that one `fsync` failed, the write fails. Without the call
/// it would succeed.
#[test]
fn the_committing_write_flushes_its_folder() {
    let text = run_failed_flush_child("folder");
    assert!(text.contains("the folder flush failed the write"), "{text}");
}

/// An AUR action's record: what it installs, the network, and each run's
/// transaction, the build's then the install's; a plain record has none.
#[test]
fn an_aur_record_keeps_both_runs_transactions() {
    let scratch = Scratch::new("journal-aur");
    let journal = Journal::new(sandbox(&scratch));
    let entry = journal.entry(&id(1), Lane::Root, &install_vlc()).unwrap();
    entry.started_aur(&[name("foo")], true);
    let context = JobContext::with_recorder(Arc::new(|_| {}), entry.clone());
    context.progress(Progress::Accepted(helper(1))).unwrap();
    let aur = journal.read(&id(1)).unwrap().aur().cloned().unwrap();
    assert_eq!(aur.build, Some(helper(1)));
    assert_eq!(aur.install, None);
    context.progress(Progress::Accepted(helper(2))).unwrap();
    entry.ended(&ok(), false);

    let record = journal.read(&id(1)).unwrap();
    assert_eq!(record.helper(), Some(&helper(2)));
    assert_eq!(
        record.aur(),
        Some(&AurRecord {
            packages: vec![name("foo")],
            network: true,
            build: Some(helper(1)),
            install: Some(helper(2)),
        })
    );
    let json = record_json(&scratch, 1);
    assert_eq!(json["aur"]["network"], true);
    assert_eq!(json["plan"]["source"], "aur");

    finished(&journal, 2, &[]);
    assert_eq!(journal.read(&id(2)).unwrap().aur(), None);
    assert!(record_json(&scratch, 2).get("aur").is_none());
}
