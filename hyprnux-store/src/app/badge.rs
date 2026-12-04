//! The desktop's updates badge after an update made in the window.
//!
//! The badge reads `updates.json`, which only `--check-updates` writes. When
//! the person updates the system here, the file would keep the old counts
//! until the next check, so the window rewrites it once it knows what still
//! waits ([`rewrite_after_update`]): the same writer and the same sorting as
//! the check, nothing run and nothing fetched.
//!
//! What waits is read the way the Updates screen reads it, from the catalog
//! that follows the update (the index is behind until pacman's databases are
//! read again), so the rewrite goes in three steps, each of which can be
//! overtaken by the next update or catalog:
//!
//! 1. an update action ends `Done`: the rewrite waits for a catalog;
//! 2. a catalog is built: what waits is read again ([`Step::AwaitRead`]);
//! 3. that read is answered: the file is rewritten, off the UI thread.
//!
//! A community app the window installed arms it the same way ([`Badge::arm`]):
//! its line counts among the apps.
//!
//! A failed or cancelled update arms nothing and a failed write only logs:
//! the badge then stays as it was until the next check.

use std::sync::Arc;

use iced::Task;

use super::Message;
use crate::planner::action::{ActionState, Intent};
use crate::sources::updates::{rewrite_after_update, Rewrite, UpdatesError};
use crate::state_dir::StateDir;
use crate::ui::updates::Pending;

/// Where the rewrite is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// Nothing to rewrite.
    Idle,
    /// An update ended: the next catalog built tells what waits.
    AwaitCatalog,
    /// What waits is being read, for the read numbered so.
    AwaitRead(u64),
}

/// The rewrite's state, and the folder it goes to.
#[derive(Debug)]
pub struct Badge {
    dir: StateDir,
    step: Step,
}

impl Badge {
    /// `dir`: the state folder, [`StateDir::Refuse`] when nothing is kept.
    pub fn new(dir: StateDir) -> Self {
        Self {
            dir,
            step: Step::Idle,
        }
    }

    #[cfg(test)]
    pub fn step(&self) -> Step {
        self.step
    }

    /// An action ended in `state`: only an update that finished arms the
    /// rewrite, with a problem to report or not (it did run). A failed or
    /// cancelled one changes nothing.
    pub fn action_ended(&mut self, intent: &Intent, state: &ActionState) {
        if matches!(intent, Intent::Update(_)) && matches!(state, ActionState::Done { .. }) {
            self.step = Step::AwaitCatalog;
        }
    }

    /// A community app was installed by the window: its line may be gone.
    pub fn arm(&mut self) {
        self.step = Step::AwaitCatalog;
    }

    /// A catalog was built, and what waits is read again as read `read`.
    /// An older read still waited for is given up: its answer is stale.
    pub fn catalog_built(&mut self, read: u64) {
        if self.step != Step::Idle {
            self.step = Step::AwaitRead(read);
        }
    }

    /// Read `read` was answered, `pending` being what waits (`None`: the
    /// source could not say). The write to make when it is the read waited
    /// for and it has an answer; with none, the next catalog is waited for.
    pub fn read_answered(&mut self, read: u64, pending: Option<&Arc<Pending>>) -> Option<Write> {
        if self.step != Step::AwaitRead(read) {
            return None;
        }
        let Some(pending) = pending else {
            self.step = Step::AwaitCatalog;
            return None;
        };
        self.step = Step::Idle;
        Some(Write {
            dir: self.dir.clone(),
            pending: Arc::clone(pending),
        })
    }
}

/// One rewrite of `updates.json`, made off the UI thread.
#[derive(Debug)]
pub struct Write {
    dir: StateDir,
    pending: Arc<Pending>,
}

impl Write {
    /// Rewrites the file. Blocks.
    pub fn run(&self) -> Result<Rewrite, UpdatesError> {
        let apps: Vec<_> = self
            .pending
            .apps
            .iter()
            .chain(self.pending.community_updates())
            .cloned()
            .collect();
        rewrite_after_update(&self.dir, &apps, &self.pending.system)
    }

    /// Runs the write on a thread of its own and returns at once. A failure
    /// only logs: the window goes on and the badge stays as the last check
    /// left it.
    pub fn spawn(self) -> Task<Message> {
        let (sender, reply) = futures_channel::oneshot::channel();
        let started = std::thread::Builder::new()
            .name("hyprnux-store-badge".into())
            .spawn(move || {
                let _ = sender.send(self.run());
            });
        if let Err(why) = started {
            eprintln!("hyprnux-store: the updates badge cannot be rewritten: {why}");
            return Task::none();
        }
        Task::perform(reply, |reply| {
            if let Ok(Err(why)) = reply {
                eprintln!("hyprnux-store: the updates badge cannot be rewritten: {why}");
            }
            Message::Done
        })
    }
}
