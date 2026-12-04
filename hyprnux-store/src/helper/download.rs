//! One root pacman run of the helper, watched from start to end
//! (`docs/privileged-helper.md` sections 6 and 7): the download step, the
//! root plan and the removal plan all go through [`run_step`]. The keyring
//! install and the commit run in the transient unit ([`super::follow`]).
//!
//! While pacman runs, one `poll` ([`RunningMutation::next`]) watches its
//! two pipes, its pidfd, the app's stdin and the signals' pipe, with no
//! timeout: no run is killed on a timer. What it reads:
//!
//! - pacman's output: kept for the parsers, each stream capped one byte
//!   past what they read whole ([`MAX_STREAM_BYTES`]), and relayed to the
//!   app line by line within the relay's bounds;
//! - the app's `cancel`, end of file on stdin, `SIGHUP`, `SIGTERM` or
//!   `SIGINT`: the run is interrupted (`SIGINT` through the pidfd) and the
//!   transaction ends `cancelled` once pacman has exited;
//! - any other line from the app ends it too, refused, after the same
//!   interruption: a message out of turn, unreadable, or past a bound.
//!
//! Before pacman starts, what already came while nothing watched (the
//! keyring install, or the helper's own work between two runs) is taken
//! the same way, and stops the step with no run started.
//!
//! Once the run is interrupted, nothing but pacman is watched until it
//! exits: the step never returns while its pacman still runs.

use std::io::Write;
use std::os::fd::{AsFd, BorrowedFd};
use std::time::{Duration, Instant};

use rustix::event::{poll, PollFd, PollFlags, Timespec};
use rustix::io::Errno;

use super::protocol::{
    self, ClientMessage, CommitResult, Detail, HelperMessage, LineError, LineReader, LineStream,
    Phase, PhaseMessage, Reason, Refusal, RefusalCode, RelayedLine, Waited,
};
use super::signals::Signals;
use crate::backend::pacman::argv::{Argv, Stage};
use crate::backend::pacman::questions::{Exit as RunExit, MAX_STREAM_BYTES};
use crate::ident::TransactionId;
#[cfg(doc)]
use crate::process::RunningMutation;
use crate::process::{Exec, ExitKind, Mutation, MutationEvent, MutationStdin, Relayed, Stream};

/// What the relay says once it stopped relaying: the one line the protocol
/// promises when the total bound is reached.
pub const RELAY_STOPPED_TEXT: &str = "[the rest of pacman's output is not shown]";

/// How long the helper waits for `confirm` once it sent `outcome`: one
/// deadline, one wait.
pub const CONFIRM_WAIT: Duration = Duration::from_secs(15 * 60);

/// How a transaction ends before its point of no return.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum End {
    /// Answered `refused` with this.
    Refused(Refusal),
    /// Answered `cancelled`: `cancel`, end of file or a signal.
    Cancelled,
    /// The commit ran: answered `result` with this.
    Result(CommitResult),
    /// The helper itself failed: nothing is answered, exit 1.
    Internal(String),
}

impl End {
    /// `refused` with `code` and a fixed `reason`.
    pub fn refused(code: RefusalCode, reason: Reason) -> Self {
        Self::Refused(Refusal {
            code,
            detail: Detail {
                reason: Some(reason),
                ..Detail::default()
            },
        })
    }

    /// `refused` with `code` alone.
    pub fn code(code: RefusalCode) -> Self {
        Self::Refused(Refusal {
            code,
            detail: Detail::default(),
        })
    }
}

/// What a finished run printed and how it ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Transcript {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub exit: RunExit,
}

/// What a run watches for the cancelling signals: a readable descriptor
/// once one came, and how to take it.
pub trait Watch {
    fn fd(&self) -> BorrowedFd<'_>;
    /// Takes what a readable [`fd`](Self::fd) holds.
    fn take(&mut self);
}

impl Watch for Signals {
    fn fd(&self) -> BorrowedFd<'_> {
        Signals::fd(self)
    }

    fn take(&mut self) {
        Signals::take(self);
    }
}

/// The signals' descriptor of someone who holds the [`Signals`] and ends
/// at the first one (the AUR build): read, never taken, so the holder
/// still sees it.
pub struct Watched<'a>(pub BorrowedFd<'a>);

impl Watch for Watched<'_> {
    fn fd(&self) -> BorrowedFd<'_> {
        self.0
    }

    fn take(&mut self) {}
}

/// What the helper reads from and writes to while a run goes on.
pub struct Wire<'a, F, W, S = Signals> {
    pub lines: &'a mut LineReader<F>,
    pub out: &'a mut W,
    pub signals: &'a mut S,
}

impl<F: AsFd, W: Write, S> Wire<'_, F, W, S> {
    /// Sends `message`; a failed write means the app is gone, which cancels.
    pub fn send(&mut self, message: &HelperMessage) -> Result<(), End> {
        protocol::send(self.out, message).map_err(|_| End::Cancelled)
    }

    pub fn phase(&mut self, phase: Phase) -> Result<(), End> {
        self.send(&HelperMessage::Phase(PhaseMessage { phase }))
    }
}

/// The one wait for the app's answer to `outcome` or `keyring_offer`: one
/// `poll`, bounded by [`CONFIRM_WAIT`], on stdin and the signals' pipe. A
/// signal, `cancel` or end of file cancels; an unreadable line refuses.
/// Any other message is the caller's to judge.
pub fn wait_for_answer<F: AsFd, W: Write>(wire: &mut Wire<'_, F, W>) -> Result<ClientMessage, End> {
    let deadline = Instant::now() + CONFIRM_WAIT;
    match wire.lines.next_line_or(deadline, wire.signals.fd()) {
        Ok(Waited::Watched) => {
            wire.signals.take();
            Err(End::Cancelled)
        }
        Ok(Waited::Line(line)) => match protocol::parse::<ClientMessage>(&line) {
            Ok(ClientMessage::Cancel(_)) => Err(End::Cancelled),
            Ok(message) => Ok(message),
            Err(_) => Err(End::refused(RefusalCode::Request, Reason::BadMessage)),
        },
        Err(error) => Err(lost_line(error)),
    }
}

/// `request`: a message of the protocol out of its turn.
pub fn unexpected() -> End {
    End::refused(RefusalCode::Request, Reason::UnexpectedMessage)
}

/// A root run of the transaction `id`, its stdin as `stdin` says.
pub fn mutation(
    stage: Stage,
    argv: Argv,
    id: &TransactionId,
    stdin: MutationStdin,
) -> Result<Mutation, End> {
    Mutation::new(stage, argv, id, stdin).map_err(|why| End::Internal(format!("{stage:?}: {why}")))
}

/// The phase a stdout line starts, if any: pacman's download announcement.
pub fn phase_of_line(line: &str) -> Option<Phase> {
    (line.trim_end() == ":: Retrieving packages...").then_some(Phase::Downloading)
}

/// Runs `mutation` to its end, as the module says. `Ok` is a run that was
/// not stopped; a stop gives the [`End`] it answers with, after pacman
/// exited, or before it started when the stop was already there.
pub fn run_step<F: AsFd, W: Write, S: Watch>(
    exec: &Exec,
    mutation: &Mutation,
    wire: &mut Wire<'_, F, W, S>,
) -> Result<Transcript, End> {
    // What came while nothing watched (the keyring install, or the
    // helper's own work between two runs) stops the transaction before
    // pacman starts, not after a start and an interruption.
    if let Some(end) = stop_already_there(wire) {
        return Err(end);
    }
    let mut running = exec
        .start(mutation)
        .map_err(|why| End::Internal(format!("pacman did not start: {why}")))?;
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let mut stop: Option<End> = None;
    let mut relaying = true;
    let mut downloading = false;
    loop {
        // A line the reader already holds is reported by no `poll`.
        if stop.is_none() {
            match wire.lines.pending() {
                Ok(Some(line)) => stop = Some(app_line(&line)),
                Ok(None) => {}
                Err(error) => stop = Some(lost_line(error)),
            }
            if stop.is_some() {
                interrupt(&mut running);
                continue;
            }
        }
        let event = {
            let watch: Vec<BorrowedFd<'_>> = if stop.is_none() {
                vec![wire.lines.fd(), wire.signals.fd()]
            } else {
                Vec::new()
            };
            running.next(&watch, None)
        };
        let event = match event {
            Ok(event) => event,
            Err(why) => {
                // Dropping the run interrupts and reaps it.
                return Err(End::Internal(format!("pacman's run: {why}")));
            }
        };
        match event {
            MutationEvent::Output {
                stream,
                bytes,
                relayed,
            } => {
                let kept = match stream {
                    Stream::Stdout => &mut stdout,
                    Stream::Stderr => &mut stderr,
                };
                keep(kept, &bytes);
                for line in relayed {
                    if let Relayed::Line {
                        stream: Stream::Stdout,
                        text,
                        ..
                    } = &line
                    {
                        if !downloading && phase_of_line(text) == Some(Phase::Downloading) {
                            downloading = true;
                            if relaying && wire.phase(Phase::Downloading).is_err() {
                                relaying = false;
                            }
                        }
                    }
                    if relaying && relay(wire, line).is_err() {
                        relaying = false;
                    }
                }
                if !relaying && stop.is_none() {
                    // Nobody reads: the app is gone.
                    stop = Some(End::Cancelled);
                    interrupt(&mut running);
                }
            }
            MutationEvent::Ready(0) => match wire.lines.read_ready() {
                Ok(Some(line)) => {
                    stop = Some(app_line(&line));
                    interrupt(&mut running);
                }
                Ok(None) => {}
                Err(error) => {
                    stop = Some(lost_line(error));
                    interrupt(&mut running);
                }
            },
            MutationEvent::Ready(_) => {
                wire.signals.take();
                stop = Some(End::Cancelled);
                interrupt(&mut running);
            }
            // No deadline was given.
            MutationEvent::Deadline => {}
            MutationEvent::Finished { status, relayed } => {
                if relaying && stop.is_none() {
                    for line in relayed {
                        if relay(wire, line).is_err() {
                            return Err(End::Cancelled);
                        }
                    }
                }
                if let Some(end) = stop {
                    return Err(end);
                }
                return Ok(Transcript {
                    stdout,
                    stderr,
                    exit: match status {
                        ExitKind::Code(code) => RunExit::Code(code),
                        ExitKind::Signal(_) => RunExit::Signal,
                    },
                });
            }
        }
    }
}

/// A stop that is already there when no run is watched: a line the reader
/// holds or can read at once (`cancel`, or any other message, which is out
/// of turn), end of file, or a signal. Taken in the order a run's own
/// `poll` takes them.
fn stop_already_there<F: AsFd, W: Write, S: Watch>(wire: &mut Wire<'_, F, W, S>) -> Option<End> {
    match wire.lines.pending() {
        Ok(Some(line)) => return Some(app_line(&line)),
        Ok(None) => {}
        Err(error) => return Some(lost_line(error)),
    }
    let (stdin, signal) = ready_now(wire.lines.fd(), wire.signals.fd());
    if stdin {
        match wire.lines.read_ready() {
            Ok(Some(line)) => return Some(app_line(&line)),
            // Part of a line: the run's own `poll` reads the rest.
            Ok(None) => {}
            Err(error) => return Some(lost_line(error)),
        }
    }
    if signal {
        wire.signals.take();
        return Some(End::Cancelled);
    }
    None
}

/// Whether `stdin` and `signals` are readable now, by one `poll` that does
/// not wait. A failed `poll` says neither: the run's own `poll` watches
/// them next.
fn ready_now(stdin: BorrowedFd<'_>, signals: BorrowedFd<'_>) -> (bool, bool) {
    let mut fds = [
        PollFd::from_borrowed_fd(stdin, PollFlags::IN),
        PollFd::from_borrowed_fd(signals, PollFlags::IN),
    ];
    let now = Timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    loop {
        match poll(&mut fds, Some(&now)) {
            Ok(_) => return (!fds[0].revents().is_empty(), !fds[1].revents().is_empty()),
            Err(Errno::INTR) => {}
            Err(_) => return (false, false),
        }
    }
}

/// `SIGINT` to the run. A failure leaves it running: the step still waits
/// for its end, which then comes from pacman itself.
fn interrupt(running: &mut crate::process::RunningMutation) {
    if let Err(why) = running.interrupt() {
        eprintln!("hyprnux-store-helper: interrupting pacman: {why}");
    }
}

/// Appends `bytes`, keeping at most one byte past what a parser reads
/// whole, so a longer stream is still seen as too long.
pub fn keep(kept: &mut Vec<u8>, bytes: &[u8]) {
    let room = (MAX_STREAM_BYTES + 1).saturating_sub(kept.len());
    kept.extend_from_slice(&bytes[..bytes.len().min(room)]);
}

/// Sends one relayed line as `line`.
pub fn relay<F: AsFd, W: Write, S>(wire: &mut Wire<'_, F, W, S>, line: Relayed) -> Result<(), End> {
    let line = match line {
        Relayed::Line { stream, text, .. } => RelayedLine {
            stream: match stream {
                Stream::Stdout => LineStream::Stdout,
                Stream::Stderr => LineStream::Stderr,
            },
            text,
        },
        Relayed::Stopped => RelayedLine {
            stream: LineStream::Stderr,
            text: RELAY_STOPPED_TEXT.to_string(),
        },
    };
    wire.send(&HelperMessage::Line(line))
}

/// What a line from the app does while pacman runs: `cancel` cancels, and
/// anything else is out of turn.
pub fn app_line(line: &[u8]) -> End {
    match protocol::parse::<ClientMessage>(line) {
        Ok(ClientMessage::Cancel(_)) => End::Cancelled,
        Ok(_) => unexpected(),
        Err(_) => End::refused(RefusalCode::Request, Reason::BadMessage),
    }
}

/// No line came from the app: end of file cancels, a bound refuses.
pub fn lost_line(error: LineError) -> End {
    match error {
        LineError::Eof => End::Cancelled,
        LineError::Timeout => End::code(RefusalCode::Timeout),
        LineError::TooLong => End::refused(RefusalCode::Request, Reason::LineTooLong),
        LineError::TooMany => End::refused(RefusalCode::Request, Reason::TooManyLines),
        LineError::Io(kind) => End::Internal(format!("reading the app's lines: {kind:?}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_pacmans_announcement_starts_the_download_phase() {
        assert_eq!(
            phase_of_line(":: Retrieving packages..."),
            Some(Phase::Downloading)
        );
        for other in [
            ":: Synchronizing package databases...",
            "  :: Retrieving packages...",
            "Retrieving packages",
            "",
        ] {
            assert_eq!(phase_of_line(other), None, "{other:?}");
        }
    }

    /// While pacman runs, `cancel` cancels and every other message refuses.
    #[test]
    fn an_app_line_during_a_run_cancels_or_refuses() {
        assert_eq!(app_line(br#"{"t":"cancel"}"#), End::Cancelled);
        assert_eq!(
            app_line(br#"{"t":"confirm","hash":"00"}"#),
            End::refused(RefusalCode::Request, Reason::UnexpectedMessage)
        );
        assert_eq!(
            app_line(br#"{"t":"hello","protocol":2}"#),
            End::refused(RefusalCode::Request, Reason::UnexpectedMessage)
        );
        assert_eq!(
            app_line(b"not json"),
            End::refused(RefusalCode::Request, Reason::BadMessage)
        );
        assert_eq!(lost_line(LineError::Eof), End::Cancelled);
        assert_eq!(
            lost_line(LineError::TooLong),
            End::refused(RefusalCode::Request, Reason::LineTooLong)
        );
        assert_eq!(
            lost_line(LineError::TooMany),
            End::refused(RefusalCode::Request, Reason::TooManyLines)
        );
    }

    /// What came while no run was watched ends the step before its pacman
    /// starts: `cancel`, end of file or a signal cancel, another message
    /// refuses. [`Exec::Refuse`] starts nothing, so a step that tried to
    /// start its run would end `Internal` instead, as it does when nothing
    /// came.
    #[test]
    fn a_stop_already_there_ends_the_step_before_pacman_starts() {
        use std::os::unix::net::UnixStream;

        use crate::backend::pacman::argv::RootSync;

        let id: TransactionId = "0123456789abcdef0123456789abcdef".parse().unwrap();
        let step = mutation(
            Stage::Download,
            RootSync::new(Vec::new()).download_step(&id),
            &id,
            MutationStdin::Null,
        )
        .unwrap();
        /// What is there when the step starts, and the stop it gives.
        struct Came {
            label: &'static str,
            bytes: &'static [u8],
            eof: bool,
            signal: bool,
            stop: Option<End>,
        }
        fn came(
            label: &'static str,
            bytes: &'static [u8],
            eof: bool,
            signal: bool,
            stop: Option<End>,
        ) -> Came {
            Came {
                label,
                bytes,
                eof,
                signal,
                stop,
            }
        }
        let cases = [
            came(
                "cancel",
                b"{\"t\":\"cancel\"}\n",
                false,
                false,
                Some(End::Cancelled),
            ),
            came(
                "out of turn",
                b"{\"t\":\"hello\",\"protocol\":2}\n",
                false,
                false,
                Some(unexpected()),
            ),
            came("eof", b"", true, false, Some(End::Cancelled)),
            came("signal", b"", false, true, Some(End::Cancelled)),
            came("part of a line", b"{\"t\":", false, false, None),
            came("nothing", b"", false, false, None),
        ];
        for Came {
            label,
            bytes,
            eof,
            signal,
            stop,
        } in cases
        {
            let (ours, mut theirs) = UnixStream::pair().unwrap();
            theirs.write_all(bytes).unwrap();
            if eof {
                theirs.shutdown(std::net::Shutdown::Write).unwrap();
            }
            let mut lines = LineReader::new(ours);
            let (mut signals, mut raise) = Signals::by_hand().unwrap();
            if signal {
                raise.write_all(&[1]).unwrap();
            }
            let mut out = Vec::new();
            let mut wire = Wire {
                lines: &mut lines,
                out: &mut out,
                signals: &mut signals,
            };
            let ended = run_step(&Exec::Refuse, &step, &mut wire);
            match stop {
                Some(stop) => assert_eq!(ended, Err(stop), "{label}"),
                None => assert!(
                    matches!(&ended, Err(End::Internal(why)) if why.starts_with("pacman did not start")),
                    "{label}: {ended:?}"
                ),
            }
            assert!(out.is_empty(), "{label}");
        }
    }

    #[test]
    fn a_transcript_keeps_one_byte_past_the_parsers_bound() {
        let mut kept = Vec::new();
        keep(&mut kept, &vec![b'a'; MAX_STREAM_BYTES - 1]);
        keep(&mut kept, b"bcd");
        assert_eq!(kept.len(), MAX_STREAM_BYTES + 1);
        keep(&mut kept, b"e");
        assert_eq!(kept.len(), MAX_STREAM_BYTES + 1);
        assert_eq!(kept.last(), Some(&b'c'));
    }
}
