//! The helper's side of the transient commit unit
//! (`docs/privileged-helper.md` section 10, "Following the run").
//!
//! [`run_unit`] writes the run's [`PlanFile`] to `<id>/plan`, makes the two
//! output files, starts `systemd-run --wait` ([`CommitUnit`]) and relays
//! what the runner writes into those files as `line` messages, until
//! `systemd-run` returns. That return is not the unit's end on its own:
//! the client can die first (a `SIGTERM` at logout, which the helper
//! ignores) while the unit runs on. [`end_unit`] then waits for the runner
//! to let go of `<id>/` before anything in it is read or removed.
//!
//! **No timer.** One `poll` on `systemd-run`'s pidfd and pipes and an
//! inotify descriptor watching `<id>/` for writes, with no timeout. Each
//! inotify event reads both files from where the last read stopped, to
//! their current end, at most [`RELAY_TOTAL_MAX`] bytes each.
//!
//! **Past the point of no return.** No app line and no signal is watched,
//! and the unit is never interrupted. A `line` the app no longer reads only
//! stops the relay: the unit goes on and finishes without the helper,
//! which may even be killed (the runner writes the result file itself).
//! `systemd-run`'s own output is not the run's and is not relayed.

use std::io::Write;
use std::os::fd::{AsFd, AsRawFd, OwnedFd};

use rustix::fs::inotify::{self, CreateFlags, WatchFlags};
use rustix::io::Errno;

use super::download::{relay, End, Wire};
use super::protocol::Phase;
use super::run_dir::RunDir;
use super::unit::{CommitUnit, PlanFile, KEYRING_END_FILE, PLAN_FILE, STDERR_FILE, STDOUT_FILE};
use crate::process::{Exec, ExitKind, MutationEvent, Relay, Relayed, Stream, RELAY_TOTAL_MAX};

/// The line after which pacman runs its post-transaction hooks: the
/// `finishing` phase, and where the commit runner starts numbering the
/// hooks.
pub const HOOKS_START: &str = ":: Running post-transaction hooks...";

/// One output file of the unit, read from where the last read stopped.
struct Followed {
    fd: OwnedFd,
    stream: Stream,
    read: u64,
}

impl Followed {
    /// Reads what was added since the last read, within
    /// [`RELAY_TOTAL_MAX`].
    fn read_new(&mut self) -> Vec<u8> {
        let mut bytes = Vec::new();
        let mut chunk = [0u8; 8192];
        while self.read < RELAY_TOTAL_MAX {
            let room = (RELAY_TOTAL_MAX - self.read).min(chunk.len() as u64) as usize;
            match rustix::io::read(&self.fd, &mut chunk[..room]) {
                Ok(0) => break,
                Ok(n) => {
                    self.read += n as u64;
                    bytes.extend_from_slice(&chunk[..n]);
                }
                Err(Errno::INTR) => {}
                // A regular file never blocks; any error ends this read.
                Err(_) => break,
            }
        }
        bytes
    }
}

/// What [`run_unit`] relays besides the lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phases {
    /// A commit: pacman's hooks start the `finishing` phase.
    Commit,
    /// A keyring install: no phase.
    None,
}

/// Runs `plan` in the transient unit of `run`'s transaction and relays its
/// output, as the module says. Gives how `systemd-run` ended, or `None`
/// when following it failed: `systemd-run` was then waited for all the
/// same. An error means the unit never started. The files are left for
/// [`end_unit`] (the runner unlinks the plan itself).
pub fn run_unit<F: AsFd, W: Write>(
    exec: &Exec,
    run: &RunDir,
    wire: &mut Wire<'_, F, W>,
    plan: &PlanFile,
    phases: Phases,
) -> Result<Option<ExitKind>, End> {
    let internal =
        |what: &str, why: &dyn std::fmt::Display| End::Internal(format!("{what}: {why}"));
    let plan = serde_json::to_vec(plan).expect("a plan file always serializes");
    run.write_private(PLAN_FILE, &plan)
        .map_err(|why| internal("the plan file", &why))?;
    let mut files = [
        Followed {
            fd: run
                .create_output(STDOUT_FILE)
                .map_err(|why| internal("the output files", &why))?,
            stream: Stream::Stdout,
            read: 0,
        },
        Followed {
            fd: run
                .create_output(STDERR_FILE)
                .map_err(|why| internal("the output files", &why))?,
            stream: Stream::Stderr,
            read: 0,
        },
    ];
    let watch = inotify::init(CreateFlags::CLOEXEC | CreateFlags::NONBLOCK)
        .map_err(|why| internal("inotify", &why))?;
    // The run folder by its descriptor: never a path that could have been
    // replaced since it was checked.
    let folder = format!("/proc/self/fd/{}", run.dir().as_raw_fd());
    inotify::add_watch(&watch, folder.as_str(), WatchFlags::MODIFY)
        .map_err(|why| internal("inotify", &why))?;

    let mut unit = exec
        .start_unit(&CommitUnit::new(run.id()), run.id())
        .map_err(|why| internal("the commit unit did not start", &why))?;
    let mut lines_of = Relay::default();
    let mut relaying = true;
    let mut finishing = phases == Phases::None;
    loop {
        let event = match unit.next(&[watch.as_fd()], None) {
            Ok(event) => event,
            Err(why) => {
                // Started, so waited for: dropping it only waits.
                eprintln!("hyprnux-store-helper: following the commit unit: {why}");
                drop(unit);
                return Ok(None);
            }
        };
        let ended = match event {
            MutationEvent::Ready(_) => {
                drain_events(&watch);
                None
            }
            MutationEvent::Finished { status, .. } => Some(status),
            // `systemd-run`'s own words, not the run's; no deadline was
            // given.
            MutationEvent::Output { .. } | MutationEvent::Deadline => continue,
        };
        let mut lines = Vec::new();
        for file in &mut files {
            let bytes = file.read_new();
            lines.extend(lines_of.push(file.stream, &bytes));
        }
        if ended.is_some() {
            lines.extend(lines_of.finish());
        }
        for line in lines {
            if !relaying {
                break;
            }
            if !finishing {
                if let Relayed::Line {
                    stream: Stream::Stdout,
                    text,
                    ..
                } = &line
                {
                    if text.trim_end() == HOOKS_START {
                        finishing = true;
                        relaying = wire.phase(Phase::Finishing).is_ok();
                    }
                }
            }
            relaying = relaying && relay(wire, line).is_ok();
        }
        if let Some(status) = ended {
            return Ok(Some(status));
        }
    }
}

/// The unit's end, for the commit and the keyring install alike, called
/// once [`run_unit`] returned however it did (`systemd-run`'s normal end,
/// its client killed, following it failed, or no unit started): the run
/// lock made exclusive on the helper's own descriptor of `<id>/`
/// ([`RunDir::wait_for_runner`]), which waits for the runner to let go of
/// it, with no timer: a commit is never cut, and this lasts as long as
/// pacman and its hooks. Then, while `<id>` still leads to the folder
/// held, `read` of what the runner left in it, and [`finish_unit`]. `None`
/// when the folder is gone or replaced: nothing in it is read or unlinked,
/// it is not removed, and the caller settles without it (the result file
/// is beside it, in `/run/hyprnux-store`).
pub fn end_unit<T>(program: &str, run: &RunDir, read: impl FnOnce(&RunDir) -> T) -> Option<T> {
    let waited = run.wait_for_runner(|| {
        eprintln!(
            "{program}: systemd-run returned while the unit's runner still holds {}: \
             waiting for it to end",
            run.path().display()
        );
    });
    match waited {
        Ok(()) => {
            let read = read(run);
            finish_unit(program, run);
            Some(read)
        }
        Err(why) => {
            eprintln!("{program}: after the unit, the run folder is not read: {why}");
            None
        }
    }
}

/// Unlinks what [`run_unit`] and the runner left in `<id>/`: the plan (if
/// the runner never took it), the output files and a keyring install's
/// end. A failure is logged only: the folder goes at cleanup.
fn finish_unit(program: &str, run: &RunDir) {
    for name in [PLAN_FILE, STDOUT_FILE, STDERR_FILE, KEYRING_END_FILE] {
        if let Err(why) = run.unlink(name) {
            eprintln!("{program}: {why}");
        }
    }
}

/// Reads every pending inotify event; only their arrival matters.
fn drain_events(watch: &OwnedFd) {
    let mut buffer = [0u8; 4096];
    loop {
        match rustix::io::read(watch, &mut buffer) {
            Ok(0) | Err(Errno::AGAIN) => return,
            Ok(_) | Err(Errno::INTR) => {}
            Err(_) => return,
        }
    }
}
