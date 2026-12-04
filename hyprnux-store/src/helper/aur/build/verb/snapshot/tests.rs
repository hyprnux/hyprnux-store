//! B3 on the stand-in `pacman` (`tests/fixtures/fake-pacman`), past B1 and
//! B2 for real, and the bench the build's pacman steps share: the
//! [`testing`](super::super::testing) sandbox with the stand-ins for
//! `pacman` and `pacman-conf`, whose runner refuses any program it has no
//! stand-in for.

use std::fs;
use std::os::unix::net::UnixStream;
use std::path::Path;

use super::super::testing::*;
use super::super::*;
use crate::helper::aur::build::runner::fake::FakeContainers;
use crate::helper::aur::protocol::AurRefusalCode;
use crate::helper::protocol::{LineStream, NoFields};
use crate::helper::signals::Signals;
use crate::test_support::Scratch;

/// The build's id on the bench ([`with_host`]'s too).
pub const ID: &str = "0123456789abcdef0123456789abcdef";

/// A download step with nothing to do, as pacman prints it.
pub const UP_TO_DATE: &str = ":: Synchronizing package databases...\n core downloading...\n \
     extra downloading...\n:: Starting full system upgrade...\n there is nothing to do\n";

/// A sandbox with the build account, `usr/bin/pacman` and
/// `usr/bin/pacman-conf` as the stand-ins, and the scenario folder `fake/`.
pub struct Bench {
    scratch: Scratch,
    root: HelperRoot,
}

impl Bench {
    pub fn new(label: &str) -> Self {
        let (scratch, root) = sandbox(label, true);
        let base = scratch.path();
        fs::create_dir_all(base.join("usr/bin")).unwrap();
        fs::create_dir_all(base.join("fake")).unwrap();
        for program in ["pacman", "pacman-conf"] {
            // A hard link, so no test holds a stand-in open for writing.
            crate::test_support::place_fixture(
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("tests/fixtures")
                    .join(format!("fake-{program}")),
                base.join("usr/bin").join(program),
            );
        }
        Self { scratch, root }
    }

    /// `fake/<name>`.
    pub fn fake(&self, name: &str, bytes: &[u8]) {
        fs::write(self.scratch.path().join("fake").join(name), bytes).unwrap();
    }

    /// What a stage prints and how it ends.
    pub fn stage(&self, stage: &str, stdout: &str, stderr: &str, status: i32) {
        self.fake(&format!("{stage}.stdout"), stdout.as_bytes());
        self.fake(&format!("{stage}.stderr"), stderr.as_bytes());
        self.fake(&format!("{stage}.status"), format!("{status}\n").as_bytes());
    }

    /// Each pacman run's argv, as the stand-in logged it.
    pub fn runs(&self) -> Vec<String> {
        fs::read_to_string(self.scratch.path().join("fake/pacman.log"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    pub fn remove(&self, at: &str) {
        fs::remove_file(self.scratch.path().join(at)).unwrap();
    }

    /// `<id>/basedb/`, which B4 makes (contract R3); B13 empties the run
    /// folder whole.
    pub fn basedb(&self) {
        fs::create_dir_all(
            self.scratch
                .path()
                .join(format!("run/hyprnux-store/{ID}/basedb")),
        )
        .unwrap();
    }

    /// [`with_host`] with the stand-in runner: B1 and B2 for real, then a
    /// signal when `signal`, `test`, B13, and nothing of the build left.
    /// The app writes `app` after the recipe.
    pub fn run<T>(
        &self,
        app: &[u8],
        signal: bool,
        test: impl FnOnce(&mut RealHost<'_, UnixStream, Vec<u8>>) -> T,
    ) -> (T, Vec<AurHelperMessage>) {
        let (ours, mut theirs) = UnixStream::pair().unwrap();
        theirs.write_all(&recipe()).unwrap();
        theirs.write_all(app).unwrap();
        let (signals, mut feed) = Signals::by_hand().unwrap();
        let mut lines = LineReader::new(ours);
        let mut out = Vec::new();
        let exec = Exec::stand_in(self.scratch.path());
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
                seams(plenty, FakeContainers::default()),
            );
            host.recipes().unwrap();
            host.folders().unwrap();
            if signal {
                feed.write_all(&[1]).unwrap();
            }
            let got = test(&mut host);
            host.end(false);
            got
        };
        nothing_left(&self.scratch);
        drop(theirs);
        (got, sent_lines(&out))
    }
}

fn download_argv() -> String {
    format!("--dbpath /run/hyprnux-store/{ID}/db -Syuw --needed --noconfirm --ask 64 ")
}

fn plan_argv() -> String {
    format!(
        "--dbpath /run/hyprnux-store/{ID}/db --logfile /dev/null -Sup --needed \
         --print-format %r/%n\\ %v "
    )
}

/// B3's end and whether it handed the snapshot on.
fn snapshot(
    bench: &Bench,
    app: &[u8],
    signal: bool,
) -> (Result<(), Stop>, bool, Vec<AurHelperMessage>) {
    let ((ended, snapshot), sent) = bench.run(app, signal, |host| {
        let ended = host.snapshot_step();
        (ended, host.steps.snapshot.is_some())
    });
    (ended, snapshot, sent)
}

/// An up-to-date system passes: protocol 1's download step, then its root
/// plan, both on the build's own run folder, with no target; pacman's
/// lines are relayed; B3 hands the snapshot on.
#[test]
fn an_up_to_date_system_passes_with_the_download_then_the_root_plan() {
    let bench = Bench::new("aur-b3-ok");
    bench.stage("download", UP_TO_DATE, "", 0);
    let (ended, snapshot, sent) = snapshot(&bench, b"", false);
    assert_eq!(ended, Ok(()));
    assert!(snapshot);
    assert_eq!(bench.runs(), [download_argv(), plan_argv()]);
    let relayed: Vec<&str> = sent
        .iter()
        .filter_map(|message| match message {
            AurHelperMessage::Line(line) if line.stream == LineStream::Stdout => {
                Some(line.text.as_str())
            }
            _ => None,
        })
        .collect();
    assert_eq!(relayed, UP_TO_DATE.lines().collect::<Vec<_>>());
}

/// A pending update in the root plan refuses `system_outdated`.
#[test]
fn a_pending_update_refuses_system_outdated() {
    let bench = Bench::new("aur-b3-outdated");
    bench.stage("download", UP_TO_DATE, "", 0);
    bench.stage("root-plan", "extra/bar 2.0-1\n", "", 0);
    let (ended, snapshot, _) = snapshot(&bench, b"", false);
    assert_eq!(ended, Err(Stop::check(AurReason::SystemOutdated)));
    assert!(!snapshot);
    assert_eq!(bench.runs().len(), 2);
}

/// A replacement the download step shows is an outdated system too, even
/// with an empty root plan (pacman's recorded transcript).
#[test]
fn a_replacement_in_the_download_refuses_system_outdated() {
    let bench = Bench::new("aur-b3-replace");
    let recorded = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/pacman/questions/real/replace.w-private.stdout.txt"
    ));
    bench.stage("download", recorded, "", 0);
    let (ended, snapshot, _) = snapshot(&bench, b"", false);
    assert_eq!(ended, Err(Stop::check(AurReason::SystemOutdated)));
    assert!(!snapshot);
}

/// A download pacman failed refuses, in `aur.1`'s words, and the root
/// plan never runs.
#[test]
fn a_failed_download_refuses_before_the_root_plan() {
    let bench = Bench::new("aur-b3-failed");
    bench.stage(
        "download",
        ":: Synchronizing package databases...\n",
        "error: failed to synchronize all databases (unexpected error)\n",
        1,
    );
    let (ended, snapshot, _) = snapshot(&bench, b"", false);
    let Err(Stop::Refused(refusal)) = ended else {
        panic!("{ended:?}");
    };
    assert_eq!(refusal.code, AurRefusalCode::Failed);
    assert!(!snapshot);
    assert_eq!(bench.runs(), [download_argv()]);
}

/// A root plan that is not `repo/name version` lines refuses whole.
#[test]
fn an_unreadable_root_plan_refuses() {
    let bench = Bench::new("aur-b3-unreadable");
    bench.stage("download", UP_TO_DATE, "", 0);
    bench.stage("root-plan", "not a plan line\n", "", 0);
    let (ended, snapshot, _) = snapshot(&bench, b"", false);
    assert!(matches!(&ended, Err(Stop::Refused(_))), "{ended:?}");
    assert!(!snapshot);
}

/// `cancel` or a signal before B3 cancels it with no pacman
/// started.
#[test]
fn a_cancel_or_a_signal_stops_b3_before_pacman() {
    let cancel = wire::to_line(&AurClientMessage::Cancel(NoFields {}));
    for (label, app, signal) in [("cancel", &cancel[..], false), ("signal", &b""[..], true)] {
        let bench = Bench::new("aur-b3-cancel");
        bench.stage("download", UP_TO_DATE, "", 0);
        let (ended, snapshot, sent) = snapshot(&bench, app, signal);
        assert_eq!(ended, Err(Stop::Cancelled), "{label}");
        assert!(!snapshot, "{label}");
        assert_eq!(bench.runs(), Vec::<String>::new(), "{label}");
        assert_eq!(sent, [], "{label}");
    }
}

/// A stand-in that cannot apply refuses: nothing runs in its place.
#[test]
fn a_missing_stand_in_refuses_and_runs_nothing() {
    let bench = Bench::new("aur-b3-missing");
    bench.remove("usr/bin/pacman");
    let (ended, snapshot, _) = snapshot(&bench, b"", false);
    assert!(
        matches!(&ended, Err(Stop::Internal(why)) if why.contains("is missing")),
        "{ended:?}"
    );
    assert!(!snapshot);
}

/// B3 needs B2's run folder: before it, nothing runs.
#[test]
fn no_snapshot_before_the_folders() {
    let bench = Bench::new("aur-b3-no-folders");
    let (ours, _theirs) = UnixStream::pair().unwrap();
    let (signals, _feed) = Signals::by_hand().unwrap();
    let mut lines = LineReader::new(ours);
    let mut out = Vec::new();
    let exec = Exec::stand_in(bench.scratch.path());
    let nodes = [node()];
    let mut host = RealHost::new(
        &mut lines,
        &mut out,
        signals.fd(),
        &bench.root,
        &exec,
        BuildId::new(ID.parse().unwrap()).unwrap(),
        &nodes,
        CALLER,
        seams(plenty, FakeContainers::default()),
    );
    assert!(matches!(host.snapshot_step(), Err(Stop::Internal(_))));
    assert_eq!(bench.runs(), Vec::<String>::new());
}
