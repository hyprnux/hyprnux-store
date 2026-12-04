// How a test waits on a child process it started (the module's doc is on
// its declaration: this file is also `include!`d, by `cloexec`'s tests,
// which the stage and check programs build too, and by
// `tests/helper_support`).

use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::process::{Child, ExitStatus, Output};
use std::time::{Duration, Instant};

use rustix::event::{poll, PollFd, PollFlags, Timespec};
use rustix::io::Errno;
use rustix::process::{pidfd_open, pidfd_send_signal, Pid, PidfdFlags, Signal};

/// What a test grants a short program (a shell line, this test binary run
/// again for one of its tests) to say everything and end, load included.
pub const WAIT: Duration = Duration::from_secs(60);

/// What a killed child is granted to end: `SIGKILL` cannot be caught, so
/// only a process stuck in the kernel takes longer.
const KILLED_END: Duration = Duration::from_secs(10);

/// How [`read_until`] stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Read {
    /// The caller's test said it had what it waited for.
    Enough,
    /// Every stream ended.
    Ended,
    /// The deadline passed first.
    Deadline,
}

/// The time left to `deadline`, as `poll` takes it.
fn left(deadline: Instant) -> Timespec {
    let left = deadline.saturating_duration_since(Instant::now());
    Timespec {
        tv_sec: left.as_secs() as _,
        tv_nsec: left.subsec_nanos() as _,
    }
}

/// Reads each of `streams` as it comes, into the buffer of the same index,
/// until `enough` says so, every stream ended, or `deadline` passed. The
/// streams are made non-blocking.
pub fn read_until(
    streams: &[BorrowedFd<'_>],
    deadline: Instant,
    mut enough: impl FnMut(&[Vec<u8>]) -> bool,
) -> (Vec<Vec<u8>>, Read) {
    for fd in streams {
        rustix::fs::fcntl_setfl(fd, rustix::fs::OFlags::NONBLOCK).expect("a non-blocking stream");
    }
    let mut said = vec![Vec::new(); streams.len()];
    let mut open = vec![true; streams.len()];
    loop {
        if enough(&said) {
            return (said, Read::Enough);
        }
        if !open.contains(&true) {
            return (said, Read::Ended);
        }
        if Instant::now() >= deadline {
            return (said, Read::Deadline);
        }
        let watched: Vec<usize> = (0..streams.len()).filter(|&index| open[index]).collect();
        let mut fds: Vec<PollFd<'_>> = watched
            .iter()
            .map(|&index| PollFd::from_borrowed_fd(streams[index], PollFlags::IN))
            .collect();
        match poll(&mut fds, Some(&left(deadline))) {
            Ok(_) | Err(Errno::INTR) => {}
            Err(errno) => panic!("poll on a child's streams: {errno}"),
        }
        let ready: Vec<usize> = watched
            .into_iter()
            .zip(&fds)
            .filter(|(_, fd)| !fd.revents().is_empty())
            .map(|(index, _)| index)
            .collect();
        drop(fds);
        for index in ready {
            let mut chunk = [0u8; 4096];
            loop {
                match rustix::io::read(streams[index], &mut chunk) {
                    Ok(0) => {
                        open[index] = false;
                        break;
                    }
                    Ok(n) => said[index].extend_from_slice(&chunk[..n]),
                    Err(Errno::INTR) => {}
                    Err(Errno::AGAIN) => break,
                    Err(errno) => panic!("reading a child's stream: {errno}"),
                }
            }
        }
    }
}

/// `child`'s pidfd: opened while `child` is not reaped, so it is that
/// process's.
pub fn pidfd(child: &Child) -> OwnedFd {
    pidfd_open(Pid::from_child(child), PidfdFlags::empty()).expect("the child's pidfd")
}

/// Whether the process of `pidfd` ended by `deadline`.
pub fn ended_by(pidfd: BorrowedFd<'_>, deadline: Instant) -> bool {
    loop {
        let mut fds = [PollFd::from_borrowed_fd(pidfd, PollFlags::IN)];
        match poll(&mut fds, Some(&left(deadline))) {
            Ok(0) if Instant::now() >= deadline => return false,
            Ok(0) | Err(Errno::INTR) => {}
            Ok(_) => return true,
            Err(errno) => panic!("poll on a child's pidfd: {errno}"),
        }
    }
}

/// Kills `child` through `pidfd` and reaps it, unless it outlives its
/// `SIGKILL` (it is then left unreaped: the test fails anyway).
pub fn kill(child: &mut Child, pidfd: BorrowedFd<'_>) {
    let _ = pidfd_send_signal(pidfd, Signal::KILL);
    if ended_by(pidfd, Instant::now() + KILLED_END) {
        let _ = child.wait();
    }
}

/// The text of what a child said on each stream, for a failure.
pub fn said_text(said: &[Vec<u8>]) -> String {
    said.iter()
        .map(|bytes| String::from_utf8_lossy(bytes).into_owned())
        .collect::<Vec<_>>()
        .join("")
}

/// `child`'s end within `bound`. Past it, the child is killed and the test
/// fails, naming `what`.
pub fn wait_within(child: &mut Child, bound: Duration, what: &str) -> ExitStatus {
    let pidfd = pidfd(child);
    if !ended_by(pidfd.as_fd(), Instant::now() + bound) {
        kill(child, pidfd.as_fd());
        panic!("{what}: still running after {bound:?}, killed");
    }
    child.wait().expect("the child's status")
}

/// What `Child::wait_with_output` gives, within `bound`: everything
/// `child` writes on the stdout and stderr it was given as pipes, then its
/// end. Past `bound`, the child is killed and the test fails, naming `what`
/// and what it said.
pub fn output_within(mut child: Child, bound: Duration, what: &str) -> Output {
    let deadline = Instant::now() + bound;
    let pidfd = pidfd(&child);
    let stdout = child.stdout.take().map(OwnedFd::from);
    let stderr = child.stderr.take().map(OwnedFd::from);
    let streams: Vec<BorrowedFd<'_>> = stdout.iter().chain(&stderr).map(AsFd::as_fd).collect();
    let (mut said, read) = read_until(&streams, deadline, |_| false);
    if read == Read::Deadline || !ended_by(pidfd.as_fd(), deadline) {
        kill(&mut child, pidfd.as_fd());
        panic!(
            "{what}: no end within {bound:?}, killed; it said: {}",
            said_text(&said)
        );
    }
    let status = child.wait().expect("the child's status");
    let stderr_bytes = if stderr.is_some() {
        said.pop().unwrap_or_default()
    } else {
        Vec::new()
    };
    let stdout_bytes = if stdout.is_some() {
        said.pop().unwrap_or_default()
    } else {
        Vec::new()
    };
    Output {
        status,
        stdout: stdout_bytes,
        stderr: stderr_bytes,
    }
}

/// A descriptor that turns readable once `bound` has passed, for a test
/// that waits through an API watching descriptors (`HelperProcess::
/// next_watching`): it watches this one too, and fails, naming what it
/// waited for, instead of hanging. Dropped first, it never turns readable,
/// and its thread ends at once.
// The helper process tests, which use it, run in debug builds only.
#[cfg_attr(not(debug_assertions), allow(dead_code))]
pub struct Deadline {
    read: OwnedFd,
    bound: Duration,
    _stop: std::sync::mpsc::Sender<()>,
}

#[cfg_attr(not(debug_assertions), allow(dead_code))]
impl Deadline {
    pub fn after(bound: Duration) -> Self {
        // Close-on-exec, as every descriptor `std` makes.
        let (read, mut write) = std::io::pipe().expect("the deadline's pipe");
        let (stop, stopped) = std::sync::mpsc::channel::<()>();
        std::thread::spawn(move || {
            if let Err(std::sync::mpsc::RecvTimeoutError::Timeout) = stopped.recv_timeout(bound) {
                let _ = std::io::Write::write_all(&mut write, b"x");
            }
        });
        Self {
            read: read.into(),
            bound,
            _stop: stop,
        }
    }

    pub fn fd(&self) -> BorrowedFd<'_> {
        self.read.as_fd()
    }

    pub fn bound(&self) -> Duration {
        self.bound
    }
}
