//! « Tout mettre à jour » with community apps: the system first, then each
//! app through its own AUR flow, one after the other. Plain data the window
//! follows (`app::update_queue`); nothing here runs anything.
//!
//! The queue only ever **opens** something: the system's review, then an
//! app's AUR flow (its warning, its recipe's review, its build, its
//! questions). Every confirm, every answer and every password is the
//! person's, in that review or on that sheet. The next app opens only once
//! the action of the one before ended `Done`, and the first only once the
//! list, read again after the system's update, says the system has nothing
//! left. « Tout mettre à jour » takes only the apps the store itself
//! installed ([`Scope::Store`], [`Scope::Everything`]); the community
//! group's button ([`Scope::Community`]) also takes the ones installed
//! outside the store from the AUR's recipe, never one it excludes; a
//! line's own button takes its app, whoever installed it.
//!
//! **A row installed outside the store** ([`QueueApp::caution`]) is
//! authorised on its own: before its flow opens, and after its end
//! whatever it is, the password polkit keeps for the store's AUR install
//! is revoked ([`Stage::Revoking`], `bus::polkit`), so the next row asks
//! for it again. A revoke that fails before the row stops the queue there
//! ([`EndKind::PasswordKept`]); one that fails after it stops the queue
//! too, and the end says a password may still be kept
//! ([`QueueEnd::password_kept`]). Its review's prepare checks the AUR's
//! answer of the moment again (`aur_confirm::prepare::HandCheck`).
//!
//! It stops at the first thing that did not end well: a review closed, a
//! question answered Cancel, a password not given, a recipe refused, a
//! build or an install that failed. Every end leaves a line over the page
//! ([`QueueEnd`]) that says what was updated and what was not.
//!
//! The queue lives in the window only: it is never written anywhere,
//! closing the window or the store ends it, and nothing starts by itself
//! at the next launch.

use std::collections::VecDeque;

use hyprnux_ui::components;
use hyprnux_ui::icons::IconName;
use hyprnux_ui::primitives::{self, ButtonVariant};
use hyprnux_ui::theme::HyprnuxTheme;
use iced::widget::column;
use iced::Element;

use crate::app::Message;
use crate::catalog::snapshot::ItemId;
use crate::i18n::{keys, I18n};
use crate::ident::{ActionId, PackageName};
use crate::sources::updates::community::Caution;
use crate::ui::review::ReviewId;

/// What the Updates screen asks of the queue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueueMsg {
    /// A button that starts a queue.
    Start(Scope),
    /// « Arrêter », on the queue's line.
    Stop,
    /// « Réessayer », on an end that offers it: a new queue over what the
    /// last one covered, from the list as it is now.
    Retry,
    /// The end's line was closed.
    EndClosed,
    /// The revoke numbered `.0` of the password polkit keeps answered
    /// ([`Stage::Revoking`]).
    // Sent off the tests' path only; the queue's tests (a `net` build's) send it.
    #[cfg_attr(all(test, not(feature = "net")), allow(dead_code))]
    Revoked(u64, crate::bus::polkit::RevokeResult),
}

/// What a queue covers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Scope {
    /// « Tout mettre à jour »: the system when it waits, then every
    /// community app the store installed (the button starts no queue while
    /// `updates.includeApps` is off).
    Everything,
    /// « Tout mettre à jour » with the system up to date: the apps the
    /// store installed, and only those. Never one installed outside the
    /// store: that is the group's button alone.
    Store,
    /// « Mettre à jour les apps de la communauté », the system already up
    /// to date: the apps the store installed and the ones installed outside
    /// it from the AUR's recipe, each reviewed and authorised on its own.
    /// Only ever started by a press of that button.
    Community,
    /// A line's « Mettre à jour »: that one app, the store's or not.
    One(PackageName),
}

/// One app of a queue: its installed package and the name it is shown by.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueApp {
    pub name: PackageName,
    pub label: String,
    /// Installed outside the store: what its review shows, and the sign
    /// that its kept password is revoked around it. `None` for the
    /// store's own.
    pub caution: Option<Caution>,
    /// What the local database says of it (`%BASE%`, `%INSTALLDATE%`),
    /// checked again against the AUR at its prepare.
    pub local_base: Option<PackageName>,
    pub install_date: Option<u64>,
}

impl QueueApp {
    /// Installed outside the store.
    pub fn by_hand(&self) -> bool {
        self.caution.is_some()
    }
}

/// When a revoke of the kept password runs, around a row installed
/// outside the store.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Revoke {
    /// Before its flow opens.
    Before,
    /// After its end: `Done` goes on to the next row, any other end is the
    /// queue's.
    After(RowEnd),
}

/// How a row ended, kept while the revoke after it runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowEnd {
    Done,
    Stopped(EndKind),
}

/// Where a queue is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stage {
    /// The system's review is open (`action` none) or its action runs.
    System {
        review: ReviewId,
        action: Option<ActionId>,
    },
    /// The list is read again after the system's update: the latest read
    /// answered is taken. `behind`: the generation of the catalog's index
    /// when a read came back behind the files, the rebuild after the
    /// update still to come.
    AwaitList { behind: Option<u64> },
    /// The app's AUR flow is open (`action` none) or its action runs.
    App {
        app: QueueApp,
        item: ItemId,
        action: Option<ActionId>,
    },
    /// The password polkit keeps is being revoked around `app`, a row
    /// installed outside the store: the answer numbered `ticket` is
    /// awaited, nothing opens meanwhile.
    Revoking {
        app: QueueApp,
        when: Revoke,
        ticket: u64,
    },
}

/// What was updated, for the end's line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Updated {
    System,
    App(String),
}

/// A queue under way.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Queue {
    pub scope: Scope,
    pub stage: Stage,
    /// The apps still to update, in their order.
    pub waiting: VecDeque<QueueApp>,
    /// How many apps the queue had when it started.
    pub total: usize,
    pub updated: Vec<Updated>,
    /// « Arrêter » was pressed while an action ran: nothing opens after it.
    pub stop_asked: bool,
    /// The rows the group's button did not take (each left to its own
    /// line), by label, for the end.
    pub excluded: Vec<String>,
}

impl Queue {
    /// The action the queue follows, once it got that far.
    pub fn action(&self) -> Option<&ActionId> {
        match &self.stage {
            Stage::System { action, .. } | Stage::App { action, .. } => action.as_ref(),
            Stage::AwaitList { .. } | Stage::Revoking { .. } => None,
        }
    }

    /// The item of the app whose flow the queue holds.
    pub fn app_item(&self) -> Option<&ItemId> {
        match &self.stage {
            Stage::App { item, .. } => Some(item),
            _ => None,
        }
    }

    /// How many apps were updated so far.
    fn apps_updated(&self) -> usize {
        self.updated
            .iter()
            .filter(|done| matches!(done, Updated::App(_)))
            .count()
    }

    /// The queue's line: what it does now.
    pub fn status(&self, i18n: &I18n) -> String {
        match &self.stage {
            Stage::System { .. } => i18n.t(keys::UPDATES_QUEUE_SYSTEM),
            Stage::AwaitList { .. } => i18n.t(keys::UPDATES_QUEUE_READING),
            Stage::App { app, .. } | Stage::Revoking { app, .. } => {
                // A row updated already counts itself while the revoke
                // after it runs.
                let counted = matches!(
                    self.stage,
                    Stage::Revoking {
                        when: Revoke::After(RowEnd::Done),
                        ..
                    }
                );
                let n = self.apps_updated() + usize::from(!counted);
                i18n.t_with(
                    keys::UPDATES_QUEUE_APP,
                    &[
                        ("name", &app.label),
                        ("n", &n.max(1).to_string()),
                        ("total", &self.total.max(1).to_string()),
                    ],
                )
            }
        }
    }

    /// The line over the screen while the queue runs, with « Arrêter ».
    pub fn view<'a>(&self, i18n: &I18n, theme: &HyprnuxTheme) -> Element<'a, Message> {
        components::alert_action(
            IconName::ArrowsClockwise,
            &self.status(i18n),
            components::AlertVariant::Info,
            &i18n.t(keys::UPDATES_QUEUE_STOP),
            Message::Queue(QueueMsg::Stop),
            theme,
        )
    }

    /// The queue ends as `kind`; `app` is the app it stopped at, if any.
    /// The apps not updated are that one and those still waiting.
    /// `password_kept`: a revoke after a row failed.
    pub fn end(self, kind: EndKind, app: Option<&QueueApp>, password_kept: bool) -> QueueEnd {
        let not_updated = app
            .into_iter()
            .chain(&self.waiting)
            .map(|app| app.label.clone())
            .collect();
        // « Tout »'s again from the system; the group's button stays the
        // group's (it never takes the system: a system behind says so);
        // one app's stays that app's.
        let retry = kind.retries().then_some(match self.scope {
            Scope::One(name) => Scope::One(name),
            Scope::Community => Scope::Community,
            Scope::Everything | Scope::Store => Scope::Everything,
        });
        QueueEnd {
            kind,
            app: app.map(|app| app.label.clone()),
            updated: self.updated,
            not_updated,
            retry,
            excluded: self.excluded,
            password_kept,
        }
    }
}

/// How a queue ended. Every end is said.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndKind {
    /// Everything it took was updated.
    Finished,
    /// The system's review was closed, or its action stopped before
    /// anything changed.
    SystemNotConfirmed,
    /// The system's review did not open.
    SystemNotOpened,
    /// A start without the system, the system not up to date.
    SystemFirst,
    /// The system's update did not end well.
    SystemFailed,
    /// After the system, the list could not be read again.
    ListUnknown,
    /// After the system, the list still has system updates.
    SystemStillBehind,
    /// An app's AUR flow did not open.
    AppNotOpened,
    /// An app's flow was closed, a question answered Cancel, a password
    /// not given: the app is as it was.
    AppNotConfirmed,
    /// An app's prepare, build or install failed.
    AppFailed,
    /// The install refused a system that is no longer up to date.
    SystemMoved,
    /// « Arrêter ».
    StopPressed,
    /// The planner or the catalog went away.
    Interrupted,
    /// The password polkit keeps could not be revoked before an app
    /// installed outside the store: it was not opened, so its password
    /// would not have been asked again.
    PasswordKept,
}

impl EndKind {
    /// Every end, for the tests that hold each to its words.
    #[cfg(test)]
    pub const ALL: [EndKind; 14] = [
        EndKind::Finished,
        EndKind::SystemNotConfirmed,
        EndKind::SystemNotOpened,
        EndKind::SystemFirst,
        EndKind::SystemFailed,
        EndKind::ListUnknown,
        EndKind::SystemStillBehind,
        EndKind::AppNotOpened,
        EndKind::AppNotConfirmed,
        EndKind::AppFailed,
        EndKind::SystemMoved,
        EndKind::StopPressed,
        EndKind::Interrupted,
        EndKind::PasswordKept,
    ];

    /// The sentence that says it, naming the app with `{{name}}`.
    fn key(self) -> crate::i18n::Key {
        match self {
            EndKind::Finished => keys::UPDATES_QUEUE_END_FINISHED,
            EndKind::SystemNotConfirmed => keys::UPDATES_QUEUE_END_SYSTEM_NOT_CONFIRMED,
            EndKind::SystemNotOpened => keys::UPDATES_QUEUE_END_SYSTEM_NOT_OPENED,
            EndKind::SystemFirst => keys::UPDATES_QUEUE_END_SYSTEM_FIRST,
            EndKind::SystemFailed => keys::UPDATES_QUEUE_END_SYSTEM_FAILED,
            EndKind::ListUnknown => keys::UPDATES_QUEUE_END_LIST_UNKNOWN,
            EndKind::SystemStillBehind => keys::UPDATES_QUEUE_END_SYSTEM_STILL_BEHIND,
            EndKind::AppNotOpened => keys::UPDATES_QUEUE_END_APP_NOT_OPENED,
            EndKind::AppNotConfirmed => keys::UPDATES_QUEUE_END_APP_NOT_CONFIRMED,
            EndKind::AppFailed => keys::UPDATES_QUEUE_END_APP_FAILED,
            EndKind::SystemMoved => keys::UPDATES_QUEUE_END_SYSTEM_MOVED,
            EndKind::StopPressed => keys::UPDATES_QUEUE_END_STOP_PRESSED,
            EndKind::Interrupted => keys::UPDATES_QUEUE_END_INTERRUPTED,
            EndKind::PasswordKept => keys::UPDATES_QUEUE_END_PASSWORD_KEPT,
        }
    }

    /// Whether the end offers « Réessayer »: the ones a new queue may get
    /// past, the list having moved since.
    pub fn retries(self) -> bool {
        matches!(
            self,
            EndKind::ListUnknown | EndKind::SystemStillBehind | EndKind::SystemMoved
        )
    }

    /// Whether the end is a success, a plain stop, or a warning.
    fn variant(self) -> components::AlertVariant {
        match self {
            EndKind::Finished => components::AlertVariant::Success,
            EndKind::SystemNotConfirmed
            | EndKind::SystemFirst
            | EndKind::AppNotConfirmed
            | EndKind::StopPressed => components::AlertVariant::Info,
            _ => components::AlertVariant::Warning,
        }
    }

    /// Whether the end names what was and was not updated: the ones that
    /// may come after the system or an app.
    fn lists(self) -> bool {
        matches!(
            self,
            EndKind::Finished
                | EndKind::AppNotOpened
                | EndKind::AppNotConfirmed
                | EndKind::AppFailed
                | EndKind::SystemMoved
                | EndKind::StopPressed
                | EndKind::Interrupted
                | EndKind::PasswordKept
        )
    }
}

/// How the last queue ended: shown over the page until closed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueEnd {
    pub kind: EndKind,
    /// The app it stopped at.
    pub app: Option<String>,
    pub updated: Vec<Updated>,
    pub not_updated: Vec<String>,
    /// What « Réessayer » starts, on an end that offers it.
    pub retry: Option<Scope>,
    /// The rows the group's button did not take, by label: each is updated
    /// on its own line.
    pub excluded: Vec<String>,
    /// A revoke of the password polkit keeps failed after a row: it may
    /// still be kept a few minutes.
    pub password_kept: bool,
}

impl QueueEnd {
    /// An end before anything was opened or done, at `app` if any.
    pub fn at_start(kind: EndKind, app: Option<String>) -> Self {
        Self {
            kind,
            app,
            updated: Vec::new(),
            not_updated: Vec::new(),
            retry: None,
            excluded: Vec::new(),
            password_kept: false,
        }
    }

    /// The end in words: how it ended, then (for an end that may come after
    /// the system or an app) what was updated, what was not and the rows
    /// the group's button left to their lines; last, when a revoke after a
    /// row failed, that the password may still be kept.
    pub fn text(&self, i18n: &I18n) -> String {
        let mut text = self.summary(i18n);
        if self.password_kept {
            text.push(' ');
            text.push_str(&i18n.t(keys::UPDATES_QUEUE_END_KEPT));
        }
        text
    }

    fn summary(&self, i18n: &I18n) -> String {
        let name = self.app.as_deref().unwrap_or_default();
        let mut text = i18n.t_with(self.kind.key(), &[("name", name)]);
        if !self.kind.lists() {
            return text;
        }
        if !self.updated.is_empty() {
            let list: Vec<String> = self
                .updated
                .iter()
                .map(|done| match done {
                    Updated::System => i18n.t(keys::UPDATES_QUEUE_END_THE_SYSTEM),
                    Updated::App(label) => label.clone(),
                })
                .collect();
            text.push(' ');
            text.push_str(&i18n.t_with(
                keys::UPDATES_QUEUE_END_UPDATED,
                &[("list", &list.join(", "))],
            ));
        }
        if !self.not_updated.is_empty() {
            text.push(' ');
            text.push_str(&i18n.t_with(
                keys::UPDATES_QUEUE_END_NOT_UPDATED,
                &[("list", &self.not_updated.join(", "))],
            ));
        }
        if !self.excluded.is_empty() {
            text.push(' ');
            text.push_str(&i18n.t_count_with(
                keys::UPDATES_QUEUE_END_EXCLUDED,
                self.excluded.len() as u64,
                &[("list", &self.excluded.join(", "))],
            ));
        }
        text
    }

    /// The line over the page, with « Réessayer » under it when the end
    /// offers it.
    pub fn view<'a>(&self, i18n: &I18n, theme: &HyprnuxTheme) -> Element<'a, Message> {
        let icon = match self.kind {
            EndKind::Finished => IconName::CheckCircle,
            _ if self.kind.variant() == components::AlertVariant::Info => IconName::Info,
            _ => IconName::Warning,
        };
        let line = components::alert(
            icon,
            &self.text(i18n),
            self.kind.variant(),
            Some(Message::Queue(QueueMsg::EndClosed)),
            theme,
        );
        if self.retry.is_none() {
            return line;
        }
        column![
            line,
            primitives::button(
                i18n.t(keys::ACTION_RETRY),
                ButtonVariant::Secondary,
                Message::Queue(QueueMsg::Retry),
                theme,
            )
        ]
        .spacing(theme.spacing().xs)
        .into()
    }
}

#[cfg(test)]
mod tests;
