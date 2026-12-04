//! The headless stream's lines and codes (`docs/headless-install.md` §3,
//! §5, §6, §9): one JSON object per line, fixed words, numbers, hashes and
//! parsed names only. pacman's text never reaches a line.

use serde::Serialize;

use crate::helper::protocol::{self, HelperMessage, Outcome, PacnewPath, Phase};
use crate::ident::{PackageName, TransactionId};
use crate::planner::pacman_runner::HelperFailure;
use crate::planner::PasswordStep;

/// The stream's protocol id, its `hello`'s: never the helper's.
pub const PROTOCOL: &str = "headless.1";

/// Every line but `outcome` is shorter than this, its newline included.
pub const LINE_MAX: usize = 4096;

/// The most lines a run prints, its terminal line included.
pub const LINES_MAX: usize = 32;

/// Exit statuses of the ends that are not a refusal.
pub const EXIT_DONE: u8 = 0;
pub const EXIT_DONE_WITH_PROBLEMS: u8 = 7;
pub const EXIT_CANCELLED: u8 = 8;

/// A `refused` line's code (§6), with its exit (§3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Code {
    Internal,
    Request,
    Protocol,
    Policy,
    LocksUnusable,
    Protected,
    Rule,
    Question,
    Changed,
    /// pacman's `db.lck` at the commit (the helper's `locked`).
    Locked,
    /// Another Store transaction holds the root lane, before any prompt.
    Busy,
    Key,
    KeyringNeeded,
    Failed,
    Timeout,
    UnsafeInstall,
    NotInstalled,
    Incomplete,
    Unsettled,
    PasswordDismissed,
    PasswordRefused,
    NotAdmin,
    Offline,
}

impl Code {
    #[cfg_attr(not(test), allow(dead_code))]
    pub const ALL: [Code; 23] = [
        Self::Internal,
        Self::Request,
        Self::Protocol,
        Self::Policy,
        Self::LocksUnusable,
        Self::Protected,
        Self::Rule,
        Self::Question,
        Self::Changed,
        Self::Locked,
        Self::Busy,
        Self::Key,
        Self::KeyringNeeded,
        Self::Failed,
        Self::Timeout,
        Self::UnsafeInstall,
        Self::NotInstalled,
        Self::Incomplete,
        Self::Unsettled,
        Self::PasswordDismissed,
        Self::PasswordRefused,
        Self::NotAdmin,
        Self::Offline,
    ];

    /// The contract's word.
    pub fn word(self) -> &'static str {
        match self {
            Self::Internal => "internal",
            Self::Request => "request",
            Self::Protocol => "protocol",
            Self::Policy => "policy",
            Self::LocksUnusable => "locks_unusable",
            Self::Protected => "protected",
            Self::Rule => "rule",
            Self::Question => "question",
            Self::Changed => "changed",
            Self::Locked => "locked",
            Self::Busy => "busy",
            Self::Key => "key",
            Self::KeyringNeeded => "keyring_needed",
            Self::Failed => "failed",
            Self::Timeout => "timeout",
            Self::UnsafeInstall => "unsafe_install",
            Self::NotInstalled => "not_installed",
            Self::Incomplete => "incomplete",
            Self::Unsettled => "unsettled",
            Self::PasswordDismissed => "password_dismissed",
            Self::PasswordRefused => "password_refused",
            Self::NotAdmin => "not_admin",
            Self::Offline => "offline",
        }
    }

    /// The process's exit status with it: the helper's numbers, then 13 and
    /// 14 of the headless mode alone. Never 126 or 127 (pkexec's).
    pub fn exit(self) -> u8 {
        match self {
            Self::Internal => 1,
            Self::Request => 2,
            Self::Protocol => 3,
            Self::Policy | Self::LocksUnusable => 4,
            Self::Protected => 5,
            Self::Rule
            | Self::Question
            | Self::Changed
            | Self::Locked
            | Self::Busy
            | Self::Key
            | Self::KeyringNeeded
            | Self::Failed => 6,
            Self::Timeout => 8,
            Self::UnsafeInstall | Self::NotInstalled => 10,
            Self::Incomplete | Self::Unsettled => 11,
            Self::PasswordDismissed | Self::PasswordRefused | Self::NotAdmin => 13,
            Self::Offline => 14,
        }
    }
}

/// The code of a run of the helper that failed. Exhaustive: a new failure
/// must pick one.
pub fn failure_code(failure: HelperFailure) -> Code {
    match failure {
        HelperFailure::Launch => Code::Internal,
        HelperFailure::AuthFailed => Code::PasswordRefused,
        HelperFailure::NotAdmin => Code::NotAdmin,
        HelperFailure::VersionMismatch | HelperFailure::Protocol => Code::Protocol,
        HelperFailure::Request => Code::Request,
        HelperFailure::Policy => Code::Policy,
        HelperFailure::LocksUnusable => Code::LocksUnusable,
        HelperFailure::Protected => Code::Protected,
        // The helper's `locked`: pacman's lock at the commit.
        HelperFailure::Busy => Code::Locked,
        HelperFailure::Question | HelperFailure::UnreadableOutput => Code::Question,
        HelperFailure::KeyNeeded => Code::Key,
        // A headless run never consents to the keyring's update: each of
        // the helper's keyring ends is the same word, as before, the key
        // files that failed the repair's checks included.
        HelperFailure::KeyringNeeded
        | HelperFailure::KeyringUpdated
        | HelperFailure::KeyringUncertain
        | HelperFailure::KeyringFiles => Code::KeyringNeeded,
        HelperFailure::Stopped => Code::Timeout,
        HelperFailure::UnsafeInstall | HelperFailure::UnsignedSource => Code::UnsafeInstall,
        HelperFailure::NotInstalled | HelperFailure::AurNotInstalled => Code::NotInstalled,
        HelperFailure::Failed | HelperFailure::BuildStopped(_) | HelperFailure::BuildFailed => {
            Code::Failed
        }
        HelperFailure::Incomplete => Code::Incomplete,
        HelperFailure::Unsettled => Code::Unsettled,
    }
}

/// One line of the stream.
#[derive(Debug)]
pub enum Line<'a> {
    Hello {
        store: &'a str,
    },
    WaitingForLock,
    Password(PasswordStep),
    Cancellable(bool),
    Accepted(&'a TransactionId),
    Phase(Phase),
    /// The helper's own line, re-serialized from the parsed outcome.
    Outcome(&'a Outcome),
    Confirm(&'a str),
    Result {
        problems: bool,
        changed: &'a [PackageName],
        pacnew: &'a [PacnewPath],
        hook_failures: &'a [u32],
        store_updated: bool,
    },
    Refused {
        code: Code,
        reason: Option<&'static str>,
    },
    Cancelled,
}

/// The wire form of the lines this module writes itself.
#[derive(Serialize)]
#[serde(tag = "t", rename_all = "snake_case")]
enum Wire<'a> {
    Hello {
        protocol: &'static str,
        store: &'a str,
    },
    WaitingForLock {},
    Password {
        state: &'static str,
    },
    Cancellable {
        value: bool,
    },
    Accepted {
        id: &'a TransactionId,
    },
    Phase {
        phase: Phase,
    },
    Confirm {
        hash: &'a str,
    },
    Result {
        status: &'static str,
        changed: &'a [PackageName],
        pacnew: &'a [PacnewPath],
        hook_failures: &'a [u32],
        store_updated: bool,
    },
    Refused {
        code: &'static str,
        detail: Detail,
    },
    Cancelled {},
}

/// `refused`'s `detail`: a fixed word, or nothing.
#[derive(Serialize)]
struct Detail {
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<&'static str>,
}

/// `line`, newline included. A `result` whose lists would reach
/// [`LINE_MAX`] drops their last entries until it fits: the Store's
/// Activity keeps the whole list.
pub fn render(line: &Line) -> Vec<u8> {
    let wire = match line {
        Line::Outcome(outcome) => {
            return protocol::to_line(&HelperMessage::Outcome((*outcome).clone()))
        }
        Line::Result {
            problems,
            changed,
            pacnew,
            hook_failures,
            store_updated,
        } => return result_line(*problems, changed, pacnew, hook_failures, *store_updated),
        Line::Hello { store } => Wire::Hello {
            protocol: PROTOCOL,
            store,
        },
        Line::WaitingForLock => Wire::WaitingForLock {},
        Line::Password(step) => Wire::Password {
            state: match step {
                PasswordStep::Asked => "asked",
                PasswordStep::Given => "given",
            },
        },
        Line::Cancellable(value) => Wire::Cancellable { value: *value },
        Line::Accepted(id) => Wire::Accepted { id },
        Line::Phase(phase) => Wire::Phase { phase: *phase },
        Line::Confirm(hash) => Wire::Confirm { hash },
        Line::Refused { code, reason } => Wire::Refused {
            code: code.word(),
            detail: Detail { reason: *reason },
        },
        Line::Cancelled => Wire::Cancelled {},
    };
    protocol::to_line(&wire)
}

fn result_line(
    problems: bool,
    changed: &[PackageName],
    pacnew: &[PacnewPath],
    hook_failures: &[u32],
    store_updated: bool,
) -> Vec<u8> {
    let (mut changed, mut pacnew, mut hook_failures) = (changed, pacnew, hook_failures);
    loop {
        let line = protocol::to_line(&Wire::Result {
            status: if problems {
                "done_with_problems"
            } else {
                "done"
            },
            changed,
            pacnew,
            hook_failures,
            store_updated,
        });
        if line.len() < LINE_MAX {
            return line;
        }
        // The longest list loses its last entry; a name is never cut.
        if changed.len() >= pacnew.len() && !changed.is_empty() {
            changed = &changed[..changed.len() - 1];
        } else if !pacnew.is_empty() {
            pacnew = &pacnew[..pacnew.len() - 1];
        } else if !hook_failures.is_empty() {
            hook_failures = &hook_failures[..hook_failures.len() - 1];
        } else {
            return line;
        }
    }
}
