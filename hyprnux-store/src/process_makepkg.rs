//! The local build of an AUR recipe: `makepkg`, started as the user and
//! never as root, in the recipe's own folder, with its packages written to
//! a folder of the app's choosing.
//!
//! One typed entry point, [`Exec::makepkg`], runs one [`MakepkgRun`]: the
//! fixed argv [`MAKEPKG_ARGS`] (no `-s`, so nothing asks for a root
//! password; no `-i`, so nothing installs), `/usr/bin/makepkg` through the
//! parent's one [`ChildCommand`] with its cleared environment, its
//! descriptor hardening and its reset signals, plus the three variables a
//! build needs and nothing else (`HOME`, `PKGDEST`, `PKGEXT`). The child
//! leads a process group of its own, killed whole at the deadline, at a
//! cancel, and when the app drops the run, so the compilers and `fakeroot`
//! under `makepkg` end with it.
//!
//! The output is never held whole: each complete line goes to the caller
//! as it comes, cleaned and bounded as every run's relay is ([`Relay`]:
//! escapes and control characters removed, [`RELAY_LINE_MAX`] per line,
//! [`RELAY_TOTAL_MAX`] in all, then one notice), and only the last
//! [`TAIL_MAX`] bytes, cleaned the same way, are kept for the end of a
//! failed build.
//!
//! The stand-in runner starts `<sandbox>/usr/bin/makepkg` the same way
//! (`tests/fixtures/fake-makepkg`); a fixture runner and the refusing one
//! start nothing. A test never starts the real `makepkg`: [`Exec::real`]
//! panics in a test build.

use std::ffi::OsString;
use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use rustix::event::{poll, PollFd, PollFlags};
use rustix::fs::{fcntl_setfl, OFlags};
use rustix::io::Errno;
use rustix::process::{pidfd_open, Pid, PidfdFlags};

use super::{
    exit_kind, time_left, ChildCommand, Exec, ExecError, ExitKind, Program, Relay, Relayed,
    Running, SpawnError, Stream, READ_CHUNK, RELAY_LINE_MAX, RELAY_TOTAL_MAX,
};

/// The one argv of a build, after the program: no prompt, no progress
/// bars, no test run, a clean build folder, and a package that already
/// exists is rebuilt. Never `-s` (root), `-i` (root), `-r` or `-C`.
pub const MAKEPKG_ARGS: [&str; 5] = [
    "--noconfirm",
    "--noprogressbar",
    "--nocheck",
    "--cleanbuild",
    "-f",
];

/// The package format the app reads ([`crate::aurcheck::package`]): set
/// beside `PKGDEST`, so a `makepkg.conf` that picks another does not
/// matter.
pub const PACKAGE_EXTENSION: &str = ".pkg.tar.zst";

/// A build, however long: past it `makepkg` and its group are killed.
pub const BUILD_TIMEOUT: Duration = Duration::from_secs(6 * 60 * 60);

/// The last bytes of output kept for a failed build's text.
pub const TAIL_MAX: usize = 16 * 1024;

/// How many reads of a pipe the end of a build takes at most, after what
/// the build left in its group was killed.
const LEFT_ROUNDS: usize = 256;

/// What the caller gets once, in place of the lines past
/// [`RELAY_TOTAL_MAX`].
const STOPPED_TEXT: &str = "[the rest of the build's output is not shown]";

/// Why a build was not started, before anything ran.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MakepkgRefused {
    #[error("{0} is not an absolute path made of plain names")]
    Path(PathBuf),
}

/// One build of one recipe: where it runs, where its packages go, and the
/// account's home.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MakepkgRun {
    folder: PathBuf,
    pkgdest: PathBuf,
    home: PathBuf,
}

impl MakepkgRun {
    /// A build of the recipe in `folder`, its packages written to
    /// `pkgdest`, for the account whose home is `home`: three absolute
    /// paths of plain names (no `..`, no `.`), so no value carries
    /// anything but a path.
    pub fn new(folder: &Path, pkgdest: &Path, home: &Path) -> Result<Self, MakepkgRefused> {
        for path in [folder, pkgdest, home] {
            if !is_plain(path) {
                return Err(MakepkgRefused::Path(path.to_owned()));
            }
        }
        Ok(Self {
            folder: folder.to_owned(),
            pkgdest: pkgdest.to_owned(),
            home: home.to_owned(),
        })
    }

    /// The command as the Details line shows it: the working folder, the
    /// variable that matters, and the program with its arguments.
    pub fn shown(&self) -> String {
        format!(
            "cd {} && PKGDEST={} {} {}",
            self.folder.display(),
            self.pkgdest.display(),
            Program::Makepkg.path(),
            MAKEPKG_ARGS.join(" ")
        )
    }

    /// The variables the child gets beside `LC_ALL` and `PATH`, in order.
    pub fn env(&self) -> [(&'static str, OsString); 3] {
        [
            ("HOME", self.home.clone().into_os_string()),
            ("PKGDEST", self.pkgdest.clone().into_os_string()),
            ("PKGEXT", OsString::from(PACKAGE_EXTENSION)),
        ]
    }

    pub fn folder(&self) -> &Path {
        &self.folder
    }
}

/// Whether `path` is absolute and made of plain names only.
fn is_plain(path: &Path) -> bool {
    let mut parts = path.components();
    let plain = parts.next() == Some(Component::RootDir)
        && parts.all(|part| matches!(part, Component::Normal(_)));
    // `components` drops a `.` in the middle and a doubled or last slash:
    // the path must be what it would be spelled again from its parts.
    plain
        && path.components().count() > 1
        && path.components().collect::<PathBuf>().as_os_str() == path.as_os_str()
}

/// How a build ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MakepkgEnd {
    /// `makepkg` ended by itself.
    Exited(ExitKind),
    /// The request to stop woke the wait: the child and its group were
    /// killed and reaped.
    Cancelled,
}

/// What a build printed at its end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MakepkgOutput {
    pub end: MakepkgEnd,
    /// The last [`TAIL_MAX`] bytes of what it printed, cleaned, stdout and
    /// stderr in the order they were read.
    pub tail: String,
}

impl Exec {
    /// Runs `run` and waits for it: `on_line` gets each complete line of
    /// output as it comes; `cancel` is the descriptor of the job's request
    /// to stop (readable once asked), polled with the child's own. Within
    /// [`BUILD_TIMEOUT`]; past it, or at a cancel, the whole group is
    /// killed and reaped.
    ///
    /// The real runner starts `/usr/bin/makepkg`, the stand-in runner its
    /// stand-in; a fixture runner and the refusing one start nothing.
    pub fn makepkg(
        &self,
        run: &MakepkgRun,
        cancel: Option<BorrowedFd<'_>>,
        on_line: &mut dyn FnMut(&str),
    ) -> Result<MakepkgOutput, ExecError> {
        let path = match self {
            Self::Real(_) => PathBuf::from(Program::Makepkg.path()),
            #[cfg(any(test, debug_assertions))]
            Self::Fixture(_) => {
                return Err(ExecError::Refused(
                    "a fixture runner starts no build".to_string(),
                ))
            }
            #[cfg(any(test, debug_assertions))]
            Self::StandIn(stand_in) => stand_in.checked(Program::Makepkg)?,
            Self::Refuse => {
                return Err(ExecError::Refused(
                    "this runner starts nothing (a build)".to_string(),
                ))
            }
        };
        run_makepkg(&path, run, cancel, BUILD_TIMEOUT, on_line)
    }
}

/// [`Exec::makepkg`] with the given `timeout`, for a test's short one.
fn run_makepkg(
    path: &Path,
    run: &MakepkgRun,
    cancel: Option<BorrowedFd<'_>>,
    timeout: Duration,
    on_line: &mut dyn FnMut(&str),
) -> Result<MakepkgOutput, ExecError> {
    let mut sink = Sink::new(on_line);
    let program = Program::Makepkg;
    let mut command = ChildCommand::new(path)
        .args(MAKEPKG_ARGS)
        .working_dir(run.folder())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .reset_signals()
        .own_process_group();
    for (name, value) in run.env() {
        command = command.build_env(name, value);
    }
    let mut child = command.spawn().map_err(|why| match why.kind() {
        io::ErrorKind::NotFound => ExecError::Missing(program),
        _ => ExecError::Spawn(SpawnError::from(why)),
    })?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    // Not reaped yet, so the pid is still this child's.
    let pid = Pid::from_raw(child.id() as i32).expect("a child has a positive pid");
    let pidfd = match pidfd_open(pid, PidfdFlags::empty()) {
        Ok(pidfd) => pidfd,
        Err(errno) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(ExecError::Io(io::Error::from(errno).kind()));
        }
    };
    let mut running = Running {
        child,
        pidfd,
        reaped: false,
        kill_group: true,
    };
    let (Some(stdout), Some(stderr)) = (stdout, stderr) else {
        return Err(ExecError::Io(io::ErrorKind::BrokenPipe));
    };
    let io_error = |why: io::Error| ExecError::Io(why.kind());
    let mut out = Lines::new(OwnedFd::from(stdout), Stream::Stdout).map_err(io_error)?;
    let mut err = Lines::new(OwnedFd::from(stderr), Stream::Stderr).map_err(io_error)?;
    let deadline = Instant::now() + timeout;
    let mut exited = false;

    // Until it exits, not until its pipes close: a daemon the build left
    // behind (a compiler cache, a build server) keeps them open for hours.
    while !exited {
        let now = Instant::now();
        if now >= deadline {
            running.kill_and_reap();
            return Err(ExecError::TimedOut(program));
        }
        let mut which: Vec<Source> = Vec::with_capacity(4);
        let mut fds: Vec<PollFd<'_>> = Vec::with_capacity(4);
        which.push(Source::Child);
        fds.push(PollFd::new(&running.pidfd, PollFlags::IN));
        if let Some(fd) = &out.fd {
            which.push(Source::Stdout);
            fds.push(PollFd::new(fd, PollFlags::IN));
        }
        if let Some(fd) = &err.fd {
            which.push(Source::Stderr);
            fds.push(PollFd::new(fd, PollFlags::IN));
        }
        if let Some(fd) = &cancel {
            which.push(Source::Cancel);
            fds.push(PollFd::new(fd, PollFlags::IN));
        }
        match poll(&mut fds, Some(&time_left(deadline, now))) {
            Ok(_) => {}
            Err(Errno::INTR) => continue,
            Err(errno) => {
                running.kill_and_reap();
                return Err(io_error(errno.into()));
            }
        }
        let ready: Vec<Source> = which
            .into_iter()
            .zip(&fds)
            .filter(|(_, fd)| !fd.revents().is_empty())
            .map(|(which, _)| which)
            .collect();
        drop(fds);
        // What it printed before a cancel is read first, so the tail of a
        // stopped build is what it said last.
        for source in ready.iter().filter(|s| !matches!(s, Source::Cancel)) {
            match source {
                Source::Child => exited = true,
                Source::Stdout => out.drain(&mut sink).map_err(|why| {
                    running.kill_and_reap();
                    io_error(why)
                })?,
                Source::Stderr => err.drain(&mut sink).map_err(|why| {
                    running.kill_and_reap();
                    io_error(why)
                })?,
                Source::Cancel => {}
            }
        }
        if ready.iter().any(|s| matches!(s, Source::Cancel)) {
            running.kill_and_reap();
            return Ok(MakepkgOutput {
                end: MakepkgEnd::Cancelled,
                tail: sink.tail.text(),
            });
        }
    }
    // What it left in its group stops first, so what is still in the pipes
    // is all there will be; that is read, and the pipes are let go.
    let status = running.end_group_and_reap().map_err(io_error)?;
    out.drain_rest(&mut sink).map_err(io_error)?;
    err.drain_rest(&mut sink).map_err(io_error)?;
    sink.finish();
    Ok(MakepkgOutput {
        end: MakepkgEnd::Exited(exit_kind(status)),
        tail: sink.tail.text(),
    })
}

/// Which descriptor of one `poll` round an entry is.
#[derive(Clone, Copy)]
enum Source {
    Child,
    Stdout,
    Stderr,
    Cancel,
}

/// The last bytes of the output.
#[derive(Default)]
struct Tail(std::collections::VecDeque<u8>);

impl Tail {
    fn push(&mut self, line: &[u8]) {
        self.0.extend(line);
        self.0.push_back(b'\n');
        let over = self.0.len().saturating_sub(TAIL_MAX);
        self.0.drain(..over);
    }

    fn text(&self) -> String {
        let bytes: Vec<u8> = self.0.iter().copied().collect();
        String::from_utf8_lossy(&bytes).into_owned()
    }
}

/// Where the output goes: each line, cleaned and bounded by a [`Relay`],
/// to the caller, and, cleaned the same way, to the [`Tail`].
struct Sink<'a> {
    /// What the caller gets: bounded in all, then one notice.
    relayed: Relay,
    /// The same lines with no bound on the total, for the tail: what a
    /// failed build said last matters most when it said a lot.
    kept: Relay,
    tail: Tail,
    on_line: &'a mut dyn FnMut(&str),
}

impl<'a> Sink<'a> {
    fn new(on_line: &'a mut dyn FnMut(&str)) -> Self {
        Self::with_total(RELAY_TOTAL_MAX, on_line)
    }

    /// A sink that stops relaying after `total_max` bytes: tests only reach
    /// a small one this way.
    fn with_total(total_max: u64, on_line: &'a mut dyn FnMut(&str)) -> Self {
        Self {
            relayed: Relay::with_caps(RELAY_LINE_MAX, total_max),
            kept: Relay::with_caps(RELAY_LINE_MAX, u64::MAX),
            tail: Tail::default(),
            on_line,
        }
    }

    fn push(&mut self, stream: Stream, bytes: &[u8]) {
        let relayed = self.relayed.push(stream, bytes);
        let kept = self.kept.push(stream, bytes);
        self.hand_over(relayed, kept);
    }

    /// The lines the pipes ended in the middle of.
    fn finish(&mut self) {
        let relayed = self.relayed.finish();
        let kept = self.kept.finish();
        self.hand_over(relayed, kept);
    }

    fn hand_over(&mut self, relayed: Vec<Relayed>, kept: Vec<Relayed>) {
        for line in relayed {
            match line {
                Relayed::Line { text, .. } => (self.on_line)(&text),
                Relayed::Stopped => (self.on_line)(STOPPED_TEXT),
            }
        }
        for line in kept {
            if let Relayed::Line { text, .. } = line {
                self.tail.push(text.as_bytes());
            }
        }
    }
}

/// One of the child's pipes, read in chunks for the [`Sink`].
struct Lines {
    fd: Option<OwnedFd>,
    stream: Stream,
}

impl Lines {
    fn new(fd: OwnedFd, stream: Stream) -> io::Result<Self> {
        fcntl_setfl(&fd, OFlags::NONBLOCK)?;
        Ok(Self {
            fd: Some(fd),
            stream,
        })
    }

    /// Reads what is left once nothing writes any more: until the pipe is
    /// closed or empty (a process that left the group and still writes is
    /// read only as far as `LEFT_ROUNDS`).
    fn drain_rest(&mut self, sink: &mut Sink<'_>) -> Result<(), io::Error> {
        for _ in 0..LEFT_ROUNDS {
            let Some(fd) = &self.fd else {
                return Ok(());
            };
            let mut ask = [PollFd::new(fd, PollFlags::IN)];
            match poll(&mut ask, Some(&rustix::time::Timespec::default())) {
                Ok(0) => return Ok(()),
                Ok(_) => {}
                Err(Errno::INTR) => continue,
                Err(errno) => return Err(errno.into()),
            }
            self.drain(sink)?;
        }
        Ok(())
    }

    /// Reads what is there (a few chunks: the pipe is polled again if it
    /// is still readable), handing it to the sink.
    fn drain(&mut self, sink: &mut Sink<'_>) -> Result<(), io::Error> {
        let mut chunk = [0u8; READ_CHUNK];
        for _ in 0..16 {
            let Some(fd) = &self.fd else {
                return Ok(());
            };
            match rustix::io::read(fd.as_fd(), &mut chunk) {
                Ok(0) => {
                    self.fd = None;
                    return Ok(());
                }
                Ok(n) => sink.push(self.stream, &chunk[..n]),
                Err(Errno::AGAIN) => return Ok(()),
                Err(Errno::INTR) => {}
                Err(errno) => return Err(errno.into()),
            }
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "process_makepkg/tests.rs"]
mod tests;

/// What a build's lines are before the caller sees them, on bytes: no
/// process (`tests.rs` runs the stand-in).
#[cfg(test)]
mod relay_tests {
    use super::*;
    use crate::process::RELAY_CUT_MARK;

    /// What `bytes` give on `stream` and at the end, and the tail's text.
    fn sink_of(total_max: u64, chunks: &[(Stream, &[u8])]) -> (Vec<String>, String) {
        let mut lines = Vec::new();
        let tail = {
            let mut on_line = |line: &str| lines.push(line.to_string());
            let mut sink = Sink::with_total(total_max, &mut on_line);
            for (stream, bytes) in chunks {
                sink.push(*stream, bytes);
            }
            sink.finish();
            sink.tail.text()
        };
        (lines, tail)
    }

    #[test]
    fn a_line_with_escapes_and_control_characters_comes_out_cleaned() {
        let (lines, tail) = sink_of(
            RELAY_TOTAL_MAX,
            &[
                (Stream::Stdout, b"==> \x1b[31mred\x1b[0m ok\x07\x01\r\n"),
                (Stream::Stderr, b"\x1b]0;title\x07warn\x00ing\xff\n"),
            ],
        );
        assert_eq!(lines, ["==> red ok", "warning\u{fffd}"]);
        assert_eq!(tail, "==> red ok\nwarning\u{fffd}\n");
    }

    #[test]
    fn a_line_past_the_line_bound_is_cut_with_the_mark() {
        let long = "x".repeat(3 * RELAY_LINE_MAX);
        let (lines, tail) = sink_of(
            RELAY_TOTAL_MAX,
            &[(Stream::Stdout, long.as_bytes()), (Stream::Stdout, b"\n")],
        );
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].len(), RELAY_LINE_MAX);
        assert!(lines[0].ends_with(RELAY_CUT_MARK), "{}", lines[0]);
        assert_eq!(tail.trim_end(), lines[0]);
    }

    #[test]
    fn output_past_the_total_bound_stops_with_one_notice_and_the_tail_goes_on() {
        let chunks: Vec<(Stream, Vec<u8>)> = (0..100)
            .map(|n| (Stream::Stdout, format!("line {n}\n").into_bytes()))
            .collect();
        let chunks: Vec<(Stream, &[u8])> = chunks
            .iter()
            .map(|(stream, bytes)| (*stream, bytes.as_slice()))
            .collect();
        let (lines, tail) = sink_of(64, &chunks);
        assert_eq!(lines.last().map(String::as_str), Some(STOPPED_TEXT));
        assert_eq!(lines.iter().filter(|l| *l == STOPPED_TEXT).count(), 1);
        assert!(lines.len() < 100, "{}", lines.len());
        assert!(lines
            .iter()
            .all(|l| l == STOPPED_TEXT || l.starts_with("line ")));
        // The end of a long build is what a failure leaves.
        assert!(tail.ends_with("line 99\n"), "{tail}");
    }

    #[test]
    fn a_last_line_without_a_newline_is_given_at_the_end() {
        let (lines, tail) = sink_of(RELAY_TOTAL_MAX, &[(Stream::Stderr, b"last\x1b[0m")]);
        assert_eq!(lines, ["last"]);
        assert_eq!(tail, "last\n");
    }
}
