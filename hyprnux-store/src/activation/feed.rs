//! The headless stream, read into the run's state. The install runs in
//! process and writes the same lines as `--install-headless`
//! (`docs/headless-install.md`); this reads each one as it is written and
//! moves the run, then maps the terminal line to a word a page shows.
//!
//! Only the closed words of the lines count (`t`, `phase`, `state`,
//! `value`, `code`, `detail.reason`): nothing of a line is copied to the
//! state or kept.

use serde_json::Value;

use super::state::{Failure, Phase, Run};
use crate::headless::line::Code;

/// How the install ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    /// Installed, with or without problems the Store tells of elsewhere.
    Done,
    Cancelled,
    Failed(Failure),
}

/// Reads the lines of one run.
#[derive(Debug, Default)]
pub struct Feed {
    hello: bool,
    /// The point of no return was passed: nothing cancels from here.
    crossed: bool,
    end: Option<End>,
}

impl Feed {
    pub fn new() -> Self {
        Self::default()
    }

    /// Reads one line and moves `run`; `true` when `run` changed.
    pub fn line(&mut self, line: &[u8], run: &mut Run) -> bool {
        // A line that is not an object with a `t` is of no use.
        let Ok(Value::Object(object)) = serde_json::from_slice::<Value>(line) else {
            return false;
        };
        let Some(kind) = object.get("t").and_then(Value::as_str) else {
            return false;
        };
        let before = run.clone();
        match kind {
            "hello" => {
                self.hello = true;
                run.cancellable = !self.crossed;
            }
            "password" => {
                if object.get("state").and_then(Value::as_str) == Some("given") {
                    run.phase = Phase::Syncing;
                }
            }
            "cancellable" => {
                let value = object.get("value").and_then(Value::as_bool);
                run.cancellable = value == Some(true) && !self.crossed;
            }
            "phase" => {
                if let Some(phase) = object
                    .get("phase")
                    .and_then(Value::as_str)
                    .and_then(phase_of)
                {
                    run.phase = phase;
                }
            }
            "confirm" => {
                self.crossed = true;
                run.cancellable = false;
            }
            "result" => {
                let done = matches!(
                    object.get("status").and_then(Value::as_str),
                    Some("done" | "done_with_problems")
                );
                self.end = Some(if done {
                    End::Done
                } else {
                    End::Failed(Failure::Failed)
                });
                run.cancellable = false;
            }
            "refused" => {
                let code = object.get("code").and_then(Value::as_str);
                let reason = object
                    .get("detail")
                    .and_then(|detail| detail.get("reason"))
                    .and_then(Value::as_str);
                self.end = Some(End::Failed(failure_of(code, reason)));
                run.cancellable = false;
            }
            "cancelled" => {
                self.end = Some(End::Cancelled);
                run.cancellable = false;
            }
            // `waiting_for_lock`, `accepted`, `outcome`: nothing to show.
            _ => {}
        }
        *run != before
    }

    /// How the run ended once `install` returned: the terminal line when
    /// there was one; a stream that began and never ended is `unsettled`
    /// (nobody knows how far it went), one that never began is `failed`.
    pub fn end(&self) -> End {
        match self.end {
            Some(end) => end,
            None if self.hello => End::Failed(Failure::Unsettled),
            None => End::Failed(Failure::Failed),
        }
    }
}

fn phase_of(word: &str) -> Option<Phase> {
    Some(match word {
        "syncing" => Phase::Syncing,
        "downloading" => Phase::Downloading,
        "checking" => Phase::Checking,
        "committing" => Phase::Committing,
        "finishing" => Phase::Finishing,
        _ => return None,
    })
}

/// The word a page shows for a `refused` line. Exhaustive over [`Code`]:
/// a new code must pick its word here.
pub fn failure_of(code: Option<&str>, reason: Option<&str>) -> Failure {
    let Some(code) = code.and_then(|word| Code::ALL.into_iter().find(|c| c.word() == word)) else {
        return Failure::Failed;
    };
    match code {
        Code::PasswordDismissed | Code::PasswordRefused | Code::NotAdmin => Failure::Denied,
        Code::Offline => Failure::Offline,
        Code::Rule => {
            if reason == Some("updates_pending") {
                Failure::UpdatesPending
            } else {
                Failure::Refused
            }
        }
        Code::Busy | Code::Locked => Failure::StoreBusy,
        Code::Incomplete | Code::Unsettled => Failure::Unsettled,
        Code::Internal
        | Code::Request
        | Code::Protocol
        | Code::Policy
        | Code::LocksUnusable
        | Code::Protected
        | Code::Question
        | Code::Changed
        | Code::Key
        | Code::KeyringNeeded
        | Code::Failed
        | Code::Timeout
        | Code::UnsafeInstall
        | Code::NotInstalled => Failure::Failed,
    }
}

#[cfg(test)]
mod tests;
