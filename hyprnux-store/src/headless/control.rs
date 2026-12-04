//! What Settings may say on the Store's stdin (`docs/headless-install.md`
//! §7, §9): `{"t":"cancel"}` lines, at most [`STDIN_LINES_MAX`] of them,
//! each at most [`STDIN_LINE_MAX`] bytes. Anything else is
//! [`Input::Bad`], and the reader stops there: the run decides what a bad
//! line means (a refusal before the point of no return, nothing after).

use std::io::{ErrorKind, Read};

use crate::helper::protocol::{self, ClientMessage};

/// The longest stdin line, its newline left out.
pub const STDIN_LINE_MAX: usize = 1024;
/// The most stdin lines a run reads.
pub const STDIN_LINES_MAX: usize = 4;

/// What the run hears from outside.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Input {
    /// A `{"t":"cancel"}` line.
    Cancel,
    /// stdin closed: Settings went away.
    Eof,
    /// Anything that is not a cancel line, or one line too many.
    Bad,
    /// SIGTERM, SIGINT or SIGHUP (never sent by this reader).
    Signal,
}

/// Reads `reader` to its end, or to its first bad line, and sends each
/// input. Never holds more than one line and one read in memory.
pub fn read_controls(mut reader: impl Read, send: &dyn Fn(Input)) {
    let mut line: Vec<u8> = Vec::with_capacity(STDIN_LINE_MAX + 1);
    let mut chunk = [0u8; 256];
    let mut seen = 0usize;
    loop {
        let read = match reader.read(&mut chunk) {
            Ok(0) => {
                // A last line without its newline is not a line.
                send(if line.is_empty() {
                    Input::Eof
                } else {
                    Input::Bad
                });
                return;
            }
            Ok(read) => read,
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Err(_) => {
                send(Input::Eof);
                return;
            }
        };
        for &byte in &chunk[..read] {
            if byte != b'\n' {
                if line.len() == STDIN_LINE_MAX {
                    send(Input::Bad);
                    return;
                }
                line.push(byte);
                continue;
            }
            if seen == STDIN_LINES_MAX || !is_cancel(&line) {
                send(Input::Bad);
                return;
            }
            seen += 1;
            line.clear();
            send(Input::Cancel);
        }
    }
}

fn is_cancel(line: &[u8]) -> bool {
    matches!(
        protocol::parse::<ClientMessage>(line),
        Ok(ClientMessage::Cancel(_))
    )
}
