//! The window's side of « Ouvrir »: starting an installed app.
//!
//! - **What starts** is the item's `launch` target, chosen with the
//!   snapshot (`catalog::launch`). The press carries only the item's id; the
//!   target is read from the snapshot shown when the press is handled, so a
//!   catalog that changed meanwhile decides, and an item with nothing to
//!   start (or no item) starts nothing.
//! - **How** is the process seam's one entry for it (`Exec::launch`): fixed
//!   programs and argv, the person's own service manager, no shell. The call
//!   runs on a thread of its own, never on the UI thread, and answers once.
//! - **A second press** of the same app while its call runs starts nothing
//!   more. Another app's press is its own call.
//! - **A failure** is one line over the page, « X n'a pas pu s'ouvrir. », and
//!   in Advanced the reason after it. Nothing is retried and nothing falls
//!   back to another way of starting the app. No timer: the line goes when
//!   it is closed or the screen is left.

use std::sync::Arc;

use iced::Task;

use super::{Message, StoreApp};
use crate::catalog::snapshot::ItemId;
use crate::i18n::{keys, I18n};
use crate::process::{Exec, LaunchError};
use crate::ui::level::Level;

/// What « Ouvrir » sends, and what comes back.
#[derive(Debug, Clone)]
pub enum LaunchMsg {
    /// « Ouvrir » was pressed on this item's card or page.
    Start(ItemId),
    /// The call for this item ended: the app's name for the line, and how.
    Ended(ItemId, String, Result<(), LaunchError>),
}

/// The line over the page after a start that failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct LaunchNotice {
    name: String,
    why: LaunchError,
}

/// What the window keeps of the starts: the runner, the calls running, and
/// the last failure.
pub(super) struct Launches {
    /// What starts apps: the real runner in the app, a fixture in tests.
    exec: Arc<Exec>,
    /// The items whose call has not answered yet.
    running: Vec<ItemId>,
    notice: Option<LaunchNotice>,
    /// In a test the call is made at once, on the fixture, and its answer
    /// held here for the test to send back.
    #[cfg(test)]
    answers: Vec<LaunchMsg>,
}

impl Launches {
    pub(super) fn new(exec: Exec) -> Self {
        Self {
            exec: Arc::new(exec),
            running: Vec::new(),
            notice: None,
            #[cfg(test)]
            answers: Vec::new(),
        }
    }

    /// The line over the page, if a start failed.
    pub(super) fn notice(&self) -> Option<&LaunchNotice> {
        self.notice.as_ref()
    }

    /// The line goes.
    pub(super) fn close_notice(&mut self) {
        self.notice = None;
    }

    #[cfg(test)]
    pub(super) fn running(&self) -> &[ItemId] {
        &self.running
    }

    /// The answers the calls of a test gave, taken.
    #[cfg(test)]
    pub(super) fn take_answers(&mut self) -> Vec<LaunchMsg> {
        std::mem::take(&mut self.answers)
    }
}

impl StoreApp {
    /// Answers `msg`.
    pub(super) fn launch(&mut self, msg: LaunchMsg) -> Task<Message> {
        match msg {
            LaunchMsg::Start(id) => self.launch_start(id),
            LaunchMsg::Ended(id, name, outcome) => {
                self.launches.running.retain(|running| *running != id);
                if let Err(why) = outcome {
                    self.launches.notice = Some(LaunchNotice { name, why });
                }
                Task::none()
            }
        }
    }

    fn launch_start(&mut self, id: ItemId) -> Task<Message> {
        if self.launches.running.contains(&id) {
            return Task::none();
        }
        let started = self
            .catalog
            .view()
            .ready()
            .and_then(|snapshot| snapshot.item(&id))
            .and_then(|item| Some((item.name.clone(), item.launch.clone()?)));
        let Some((name, target)) = started else {
            return Task::none();
        };
        self.launches.notice = None;
        self.launches.running.push(id.clone());
        #[cfg(test)]
        {
            let outcome = self.launches.exec.launch(&target);
            self.launches
                .answers
                .push(LaunchMsg::Ended(id, name, outcome));
            Task::none()
        }
        #[cfg(not(test))]
        run_launch(Arc::clone(&self.launches.exec), id, name, target)
    }
}

#[cfg(not(test))]
/// Runs the start off the UI thread; the answer comes as
/// [`LaunchMsg::Ended`].
fn run_launch(
    exec: Arc<Exec>,
    id: ItemId,
    name: String,
    target: crate::process::LaunchTarget,
) -> Task<Message> {
    let (sender, answer) = futures_channel::oneshot::channel();
    let spawned = std::thread::Builder::new()
        .name("hyprnux-store-launch".into())
        .spawn(move || {
            let _ = sender.send(exec.launch(&target));
        });
    let refused = LaunchError::NotStarted(crate::process::ExecError::Refused(
        "the thread could not start".into(),
    ));
    match spawned {
        Ok(_) => {
            let fallback = refused;
            Task::perform(answer, move |answer| {
                Message::Launch(LaunchMsg::Ended(id, name, answer.unwrap_or(Err(fallback))))
            })
        }
        Err(_) => Task::done(Message::Launch(LaunchMsg::Ended(id, name, Err(refused)))),
    }
}

/// The line's text: the plain sentence in Basic, and in Advanced the reason
/// after it.
pub(super) fn notice_text(i18n: &I18n, level: Level, notice: &LaunchNotice) -> String {
    let basic = i18n.t_with(keys::LAUNCH_FAILED, &[("name", &notice.name)]);
    if !level.is_advanced() {
        return basic;
    }
    let reason = match &notice.why {
        LaunchError::NotAnApp | LaunchError::NotAShape => i18n.t(keys::LAUNCH_ADVANCED_REFUSED),
        LaunchError::NoLauncherFile => i18n.t(keys::LAUNCH_ADVANCED_NO_LAUNCHER),
        LaunchError::Missing(program) => i18n.t_with(
            keys::LAUNCH_ADVANCED_MISSING,
            &[("program", program.path())],
        ),
        LaunchError::NoSession => i18n.t(keys::LAUNCH_ADVANCED_NO_SESSION),
        LaunchError::Failed { detail, .. } => {
            i18n.t_with(keys::LAUNCH_ADVANCED_FAILED, &[("detail", detail)])
        }
        LaunchError::NotStarted(why) => i18n.t_with(
            keys::LAUNCH_ADVANCED_NOT_STARTED,
            &[("detail", &why.to_string())],
        ),
    };
    format!("{basic}\n{reason}")
}
