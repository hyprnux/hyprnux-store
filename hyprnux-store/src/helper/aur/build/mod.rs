//! The `build` verb's root side (`docs/privileged-helper.md` sections 9.2
//! to 9.6): its steps, paths and limits, the container argvs, and the
//! lifecycle that runs them in order.

pub mod blake2b;
pub mod checks;
pub mod container;
pub mod export;
pub mod folders;
pub mod ingest;
pub mod lifecycle;
pub mod limits;
pub mod netsign;
pub mod paths;
pub mod runner;
pub mod step;
pub mod sweep;
pub mod verb;

use super::protocol::{AurDetail, AurReason, AurRefusal, AurRefusalCode};

/// Why the build stopped before `built`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stop {
    /// Answered with this `refused` line (boxed: a refusal is far larger
    /// than the other two).
    Refused(Box<AurRefusal>),
    /// `cancel`, end of file or a signal: answered `cancelled`.
    Cancelled,
    /// Nothing is answered; the text is for the log.
    Internal(String),
}

impl Stop {
    pub fn refused(code: AurRefusalCode, reason: Option<AurReason>) -> Self {
        Self::Refused(Box::new(AurRefusal {
            code,
            detail: AurDetail {
                reason,
                ..AurDetail::default()
            },
        }))
    }

    /// `build_check` with `reason`.
    pub fn check(reason: AurReason) -> Self {
        Self::refused(AurRefusalCode::BuildCheck, Some(reason))
    }
}
