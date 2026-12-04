//! Making a review's plan, off the UI thread.
//!
//! The planner's call blocks (pacman runs on a private copy of the
//! databases), so it runs on a thread of its own and answers on a oneshot
//! channel the window waits on as a task. No timer, no polling: the
//! answer wakes the window.
//!
//! A pacman plan first refreshes the private copy on that thread
//! (`net` feature, [`DbRefresh`]): it is made on today's lists, so the
//! helper finds the plan the person saw. Offline, the plan is made on the
//! copy as it is.

use std::sync::Arc;

use futures_channel::oneshot;

use crate::backend::traits::Backend;
use crate::backend::transaction::Transaction;
use crate::backend::types::CancelToken;
use crate::planner::action::Intent;
use crate::planner::engine::plan_again;
use crate::planner::StoreError;
#[cfg(feature = "net")]
use crate::sources::updates::db_refresh::DbRefresh;

/// The plan of an intent, or why it could not be made.
pub type PlanResult = Result<Transaction, StoreError>;

/// What runs on the planning thread before the plan: the refresh of the
/// pacman copy the plan reads, for a pacman plan (`net` feature).
#[cfg(feature = "net")]
pub type Before = Option<DbRefresh>;
/// Nothing runs before a plan without the `net` feature.
#[cfg(not(feature = "net"))]
pub type Before = Option<std::convert::Infallible>;

/// Starts planning `intent` on `backend` and returns at once, `before`
/// run first on the same thread. `cancel` stops a plan the window no
/// longer wants. The reply is the plan or its error; if the thread ends
/// without one, the receiver says so (see [`lost`]). Fails only when no
/// thread can be started.
pub fn spawn(
    backend: Arc<dyn Backend>,
    intent: Intent,
    cancel: CancelToken,
    before: Before,
) -> Result<oneshot::Receiver<PlanResult>, StoreError> {
    let (sender, reply) = oneshot::channel();
    std::thread::Builder::new()
        .name("hyprnux-store-plan".into())
        .spawn(move || {
            run_before(before, &cancel);
            // A closed receiver: the review went away, nobody wants it.
            let _ = sender.send(plan_again(&intent, &backend, &cancel));
        })
        .map_err(StoreError::Thread)?;
    Ok(reply)
}

/// The refresh before a plan. What it came to is not the plan's business:
/// a copy left as it was (offline, pacman busy, a mirror down) is planned
/// on as it is, and the helper's own check stays the guard.
#[cfg(feature = "net")]
fn run_before(before: Before, cancel: &CancelToken) {
    if let Some(refresh) = before {
        let _ = refresh.run(cancel);
    }
}

#[cfg(not(feature = "net"))]
fn run_before(_: Before, _: &CancelToken) {}

/// What a thread that ended without answering (a panic) says.
pub fn lost() -> StoreError {
    StoreError::JobLost
}
