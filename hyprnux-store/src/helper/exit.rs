//! The helper's exit codes. The app reads the protocol's lines first; the
//! exit code says the same thing for a run whose output was lost.
//!
//! None is 126 or 127: those are pkexec's own (the prompt dismissed, not
//! authorized), and the app must never read a helper's exit as one of them.

use super::aur::protocol::AurRefusalCode;
use super::protocol::RefusalCode;

/// How the helper ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exit {
    /// The transaction ran and finished.
    Done,
    /// The helper itself failed: nothing it was asked for was started.
    Internal,
    /// No argument was expected, the environment or the request is not
    /// valid, or its scope is not `system`.
    Request,
    /// The protocol majors differ, or the first line is not a `hello`.
    Protocol,
    /// A lock forbids it, or the lock files cannot be used.
    Policy,
    /// It would remove or replace a protected package.
    Protected,
    /// Any other refusal of the plan (`refused` says which).
    Refused,
    /// The transaction ran, with a problem (a hook failed).
    DoneWithProblems,
    /// Cancelled, the app gone or silent before the point of no return:
    /// nothing changed.
    Cancelled,
    /// Debug builds only: a sandbox or test variable seen as uid 0.
    TestVariableAsRoot,
    /// The entry point or its data is not installed safely.
    UnsafeInstall,
    /// The commit started and did not finish.
    Incomplete,
    /// An AUR build ran and did not produce what was planned
    /// (`build_failed`): nothing on the system changed.
    BuildFailed,
}

impl Exit {
    pub const ALL: [Exit; 13] = [
        Self::Done,
        Self::Internal,
        Self::Request,
        Self::Protocol,
        Self::Policy,
        Self::Protected,
        Self::Refused,
        Self::DoneWithProblems,
        Self::Cancelled,
        Self::TestVariableAsRoot,
        Self::UnsafeInstall,
        Self::Incomplete,
        Self::BuildFailed,
    ];

    /// The process exit status.
    pub const fn code(self) -> u8 {
        match self {
            Self::Done => 0,
            Self::Internal => 1,
            Self::Request => 2,
            Self::Protocol => 3,
            Self::Policy => 4,
            Self::Protected => 5,
            Self::Refused => 6,
            Self::DoneWithProblems => 7,
            Self::Cancelled => 8,
            Self::TestVariableAsRoot => 9,
            Self::UnsafeInstall => 10,
            Self::Incomplete => 11,
            Self::BuildFailed => 12,
        }
    }

    /// The exit that goes with a `refused` line.
    pub const fn for_refusal(code: RefusalCode) -> Exit {
        match code {
            RefusalCode::Protocol => Self::Protocol,
            RefusalCode::Request | RefusalCode::Scope => Self::Request,
            RefusalCode::Policy | RefusalCode::LocksUnusable => Self::Policy,
            RefusalCode::Protected => Self::Protected,
            RefusalCode::Timeout => Self::Cancelled,
            RefusalCode::UnsafeInstall => Self::UnsafeInstall,
            RefusalCode::Locked
            | RefusalCode::Question
            | RefusalCode::Key
            | RefusalCode::KeyringFallback
            | RefusalCode::KeyringChanged
            | RefusalCode::KeyringUncertain
            | RefusalCode::KeyringFiles
            | RefusalCode::Hash
            | RefusalCode::Changed
            | RefusalCode::BuildCheck
            | RefusalCode::Failed => Self::Refused,
        }
    }

    /// The exit that goes with an `aur.1` `refused` line: protocol 1's for
    /// the codes they share, [`Exit::BuildFailed`] for `build_failed`.
    pub const fn for_aur_refusal(code: AurRefusalCode) -> Exit {
        match code {
            AurRefusalCode::Protocol => Self::Protocol,
            AurRefusalCode::Request | AurRefusalCode::Scope => Self::Request,
            AurRefusalCode::Policy | AurRefusalCode::LocksUnusable => Self::Policy,
            AurRefusalCode::Protected => Self::Protected,
            AurRefusalCode::Timeout => Self::Cancelled,
            AurRefusalCode::UnsafeInstall => Self::UnsafeInstall,
            AurRefusalCode::BuildFailed => Self::BuildFailed,
            AurRefusalCode::Locked
            | AurRefusalCode::Question
            | AurRefusalCode::Key
            | AurRefusalCode::Hash
            | AurRefusalCode::Changed
            | AurRefusalCode::BuildCheck
            | AurRefusalCode::Failed => Self::Refused,
        }
    }

    /// Ends the process with this exit.
    // The entry points' alone.
    #[cfg_attr(test, allow(dead_code))]
    pub fn exit(self) -> ! {
        std::process::exit(i32::from(self.code()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_exit_table_is_the_documented_one() {
        let table: Vec<(Exit, u8)> = Exit::ALL.iter().map(|&e| (e, e.code())).collect();
        assert_eq!(
            table,
            [
                (Exit::Done, 0),
                (Exit::Internal, 1),
                (Exit::Request, 2),
                (Exit::Protocol, 3),
                (Exit::Policy, 4),
                (Exit::Protected, 5),
                (Exit::Refused, 6),
                (Exit::DoneWithProblems, 7),
                (Exit::Cancelled, 8),
                (Exit::TestVariableAsRoot, 9),
                (Exit::UnsafeInstall, 10),
                (Exit::Incomplete, 11),
                (Exit::BuildFailed, 12),
            ]
        );
    }

    #[test]
    fn no_exit_code_is_pkexecs_own_or_shared() {
        let mut codes: Vec<u8> = Exit::ALL.iter().map(|e| e.code()).collect();
        assert!(!codes.contains(&126) && !codes.contains(&127));
        codes.sort_unstable();
        codes.dedup();
        assert_eq!(codes.len(), Exit::ALL.len(), "two exits share a code");
    }

    #[test]
    fn each_refusal_has_its_exit() {
        let expected = |code| match code {
            RefusalCode::Protocol => 3,
            RefusalCode::Request | RefusalCode::Scope => 2,
            RefusalCode::Policy | RefusalCode::LocksUnusable => 4,
            RefusalCode::Protected => 5,
            RefusalCode::Timeout => 8,
            RefusalCode::UnsafeInstall => 10,
            _ => 6,
        };
        for code in RefusalCode::ALL {
            assert_eq!(Exit::for_refusal(code).code(), expected(code), "{code:?}");
        }
        // No protocol 1 refusal ends with an AUR build's own exit.
        assert!(RefusalCode::ALL
            .iter()
            .all(|&code| Exit::for_refusal(code) != Exit::BuildFailed));
    }

    /// The codes `aur.1` shares with protocol 1 end alike; `build_failed`
    /// alone is exit 12.
    #[test]
    fn each_aur_refusal_has_its_exit() {
        for code in AurRefusalCode::ALL {
            let got = Exit::for_aur_refusal(code);
            match code.shared() {
                Some(shared) => assert_eq!(got, Exit::for_refusal(shared), "{code:?}"),
                None => {
                    assert_eq!(code, AurRefusalCode::BuildFailed);
                    assert_eq!(got.code(), 12);
                }
            }
        }
    }
}
