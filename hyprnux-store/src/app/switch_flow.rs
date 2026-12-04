//! The window's side of « Changer de version » (`ui::switch`): the
//! question, then, to the official version, the removal's review and, once
//! its action has ended well, the install's; to the community's, the AUR
//! flow, whose build press hands the run the app's packages to remove
//! after the build. Each step goes through the window's own paths
//! (`review`, `confirm`, the AUR flow): nothing here starts a process or
//! asks for a password by itself.
//!
//! Every way a change ends leaves no change behind it: an action's end
//! ([`StoreApp::switch_after`], also for an action taken out of its lane
//! before it started), and, after every message, a review closed or an AUR
//! flow that went another way ([`StoreApp::switch_sync`]). Each end that is not the other version
//! installed leaves its line over the page ([`SwitchEnd`]).

use iced::Task;

use super::{Message, StoreApp};
use crate::actions::Origin;
use crate::catalog::snapshot::ItemId;
use crate::catalog::PackageKey;
use crate::ident::{ActionId, PackageName, SourceId};
use crate::planner::action::{
    Action, ActionState, Changed, Failure, Intent, RemoveMode, StoreErrorKind,
};
use crate::planner::pacman_runner::HelperFailure;
use crate::planner::StoreError;
use crate::ui::browse::installed_source;
use crate::ui::review::{self, ReviewId};
use crate::ui::switch::{EndKind, Removal, Stage, Switch, SwitchEnd, SwitchMsg, Then};
use crate::ui::variant_picker::PickerMsg;

impl StoreApp {
    /// What the question, the page's button and the line ask for.
    pub(super) fn switch(&mut self, msg: SwitchMsg) -> Task<Message> {
        match msg {
            SwitchMsg::Ask(item, to) => {
                // A change under way stays: one at a time. Only the
                // question is asked again.
                if !self.switch.as_ref().is_some_and(Switch::holds) {
                    self.switch = self.switch_for(&item, to);
                }
                Task::none()
            }
            SwitchMsg::Proceed => self.switch_proceed(),
            SwitchMsg::Dismiss => {
                if self.switch.as_ref().is_some_and(Switch::is_asking) {
                    self.switch = None;
                }
                Task::none()
            }
            SwitchMsg::EndClosed => {
                self.switch_end = None;
                Task::none()
            }
        }
    }

    /// Whether the question is on screen: it takes the keyboard.
    pub(super) fn switch_asking(&self) -> bool {
        self.switch.as_ref().is_some_and(Switch::is_asking)
    }

    /// Another screen: a question still asked goes, so it never shows over
    /// another page.
    pub(super) fn switch_left(&mut self) {
        if self.switch_asking() {
            self.switch = None;
        }
    }

    /// The change of `item` to `to`, when the app is installed from another
    /// source and `to` can install it here.
    fn switch_for(&self, item: &ItemId, to: SourceId) -> Option<Switch> {
        // The Updates screen's queue holds the AUR flow: one at a time.
        if self.queue.is_some() {
            return None;
        }
        let snapshot = self.catalog.view().ready()?;
        let item = snapshot.item(item)?;
        let installed = review::remove_targets(item)?;
        if installed_source(&item.entry).is_none_or(|from| from == to) {
            return None;
        }
        if !self.can_remove() {
            return None;
        }
        let then = match to {
            SourceId::Pacman if self.can_install() => {
                Then::Official(official(item.entry.offerings()))
            }
            SourceId::Aur if self.aur_installable() && snapshot.aur_entry(item).is_some() => {
                Then::Community(installed)
            }
            _ => return None,
        };
        if matches!(&then, Then::Official(names) if names.is_empty()) {
            return None;
        }
        Some(Switch {
            item: item.id.clone(),
            name: item.name.clone(),
            to: then,
            stage: Stage::Asking,
        })
    }

    /// « Continuer »: to the official version, the review of the app's
    /// removal opens; to the community's, the AUR flow of the app, as the
    /// page's Install opens it.
    fn switch_proceed(&mut self) -> Task<Message> {
        let Some(switch) = self.switch.take_if(|switch| switch.is_asking()) else {
            return Task::none();
        };
        self.switch_end = None;
        if let Then::Community(_) = &switch.to {
            let item = switch.item.clone();
            self.switch = Some(Switch {
                stage: Stage::Community {
                    action: None,
                    removal: Removal::NotYet,
                },
                ..switch
            });
            // A flow that does not open ends the change after this message
            // (`switch_sync`), and says so.
            return self.aur_picker(item, PickerMsg::Install);
        }
        let targets = self
            .catalog
            .view()
            .ready()
            .and_then(|snapshot| snapshot.item(&switch.item))
            .and_then(review::remove_targets);
        let Some(targets) = targets else {
            self.switch_ended(&switch, EndKind::Kept);
            return Task::none();
        };
        // The app alone: what it pulled in stays for the official version.
        let intent = Intent::Remove(targets, RemoveMode::TargetsOnly);
        let (task, opened) = self.switch_review(intent, Origin::Item(switch.item.clone()));
        match opened {
            Some(review) => {
                self.switch = Some(Switch {
                    stage: Stage::Removing {
                        review,
                        action: None,
                    },
                    ..switch
                });
            }
            None => self.switch_ended(&switch, EndKind::Kept),
        }
        task
    }

    /// Opens the review of `intent`: its id, when a new one opened.
    pub(super) fn switch_review(
        &mut self,
        intent: Intent,
        origin: Origin,
    ) -> (Task<Message>, Option<ReviewId>) {
        let before = self.reviews.open().map(review::ReviewState::id);
        let task = self.review(intent, origin);
        let opened = self
            .reviews
            .open()
            .map(review::ReviewState::id)
            .filter(|open| Some(*open) != before);
        (task, opened)
    }

    /// Review `review` was confirmed and queued as action `id`: when it is
    /// a review of a change, the change follows that action.
    pub(super) fn switch_confirmed(&mut self, review: ReviewId, id: &ActionId) {
        if let Some(
            Stage::Removing {
                review: ours,
                action,
            }
            | Stage::Installing {
                review: ours,
                action,
            },
        ) = self.switch.as_mut().map(|switch| &mut switch.stage)
        {
            if *ours == review && action.is_none() {
                *action = Some(id.clone());
            }
        }
    }

    /// The build press of `item`'s AUR flow: what its run removes. `None`
    /// for a plain install; for the change to the community's under way,
    /// the app's installed packages the question named, each still one of
    /// the app's installed packages now, or a refusal.
    pub(super) fn switch_replaces(
        &self,
        item: &ItemId,
    ) -> Option<Result<Vec<PackageName>, StoreError>> {
        let switch = self.switch.as_ref().filter(|switch| {
            &switch.item == item && matches!(switch.stage, Stage::Community { action: None, .. })
        })?;
        let Then::Community(names) = &switch.to else {
            return None;
        };
        let now = self
            .catalog
            .view()
            .ready()
            .and_then(|snapshot| snapshot.item(item))
            .and_then(review::remove_targets)
            .unwrap_or_default();
        Some(
            if !names.is_empty() && names.iter().all(|name| now.contains(name)) {
                Ok(names.clone())
            } else {
                Err(StoreError::Refused(
                    "the app's installed packages are not the ones asked about".into(),
                ))
            },
        )
    }

    /// The AUR flow of `item` queued action `id`: the change to the
    /// community's under way follows it.
    pub(super) fn switch_started(&mut self, item: &ItemId, id: &ActionId) {
        if let Some(switch) = self.switch.as_mut().filter(|switch| &switch.item == item) {
            if let Stage::Community { action, .. } = &mut switch.stage {
                if action.is_none() {
                    *action = Some(id.clone());
                }
            }
        }
    }

    /// Action `id` reported how far its removal got.
    pub(super) fn switch_removal(&mut self, id: &ActionId, now: Removal) {
        if let Some(Stage::Community {
            action: Some(action),
            removal,
        }) = self.switch.as_mut().map(|switch| &mut switch.stage)
        {
            if action == id {
                *removal = now;
            }
        }
    }

    /// Action `id` is over, as `over` says: when it is a change's, the
    /// change goes on or ends, and an end that is not the other version
    /// installed says so.
    pub(super) fn switch_after(&mut self, id: &ActionId, over: ActionOver) -> Task<Message> {
        let Some(switch) = self.switch.take_if(|switch| switch.action() == Some(id)) else {
            return Task::none();
        };
        let action = self.actions.get(id).map(|shown| shown.action);
        let done = matches!(action.map(Action::state), Some(ActionState::Done { .. }));
        let untouched = untouched(action, over);
        let next = over == ActionOver::Ended { prepares: true };
        let step = match (&switch.stage, &switch.to) {
            (Stage::Removing { .. }, Then::Official(names)) if done => {
                After::Install(names.clone())
            }
            (Stage::Removing { .. }, _) if untouched => After::End(EndKind::Kept),
            (Stage::Removing { .. }, _) => After::End(EndKind::Stopped),
            (Stage::Installing { .. }, _) if done => After::Over,
            (Stage::Installing { .. }, _) => After::End(EndKind::NotReplacedOfficial),
            (Stage::Community { .. }, _) if done => After::Over,
            // Another variant taken on the sheet: its review and build, for
            // the same change.
            (
                Stage::Community {
                    removal: Removal::NotYet,
                    ..
                },
                _,
            ) if next => After::Again,
            (Stage::Community { removal, .. }, _) => After::End(match removal {
                Removal::NotYet => EndKind::Kept,
                Removal::Started => EndKind::Stopped,
                Removal::Done => EndKind::NotReplacedCommunity,
            }),
            (Stage::Asking, _) => After::Over,
        };
        match step {
            After::Install(names) => {
                let (task, opened) =
                    self.switch_review(Intent::Install(names), Origin::Item(switch.item.clone()));
                match opened {
                    Some(review) => {
                        self.switch = Some(Switch {
                            stage: Stage::Installing {
                                review,
                                action: None,
                            },
                            ..switch
                        });
                    }
                    // The review did not open (a refusal, the planner
                    // gone): said, never silent.
                    None => self.switch_ended(&switch, EndKind::NotReplacedOfficial),
                }
                task
            }
            After::Again => {
                self.switch = Some(Switch {
                    stage: Stage::Community {
                        action: None,
                        removal: Removal::NotYet,
                    },
                    ..switch
                });
                Task::none()
            }
            After::End(kind) => {
                self.switch_ended(&switch, kind);
                Task::none()
            }
            After::Over => Task::none(),
        }
    }

    /// After every message: a change whose review or AUR flow went
    /// another way (replaced, closed, never opened) ends, and an action
    /// that ended without its end reaching [`Self::switch_after`] ends it
    /// too. No change is left waiting on nothing.
    pub(super) fn switch_sync(&mut self) -> Task<Message> {
        let Some(switch) = &self.switch else {
            return Task::none();
        };
        if let Some(id) = switch.action() {
            if self.action_over(id) {
                let id = id.clone();
                return self.switch_after(&id, ActionOver::Found);
            }
            return Task::none();
        }
        let kind = match &switch.stage {
            Stage::Removing { review, .. } if !self.review_open(*review) => EndKind::Kept,
            Stage::Installing { review, .. } if !self.review_open(*review) => {
                EndKind::NotReplacedOfficial
            }
            Stage::Community { .. } if !self.switch_flow_open(&switch.item) => EndKind::Kept,
            _ => return Task::none(),
        };
        if let Some(switch) = self.switch.take() {
            self.switch_ended(&switch, kind);
        }
        Task::none()
    }

    /// Whether the AUR flow of `item` is on screen or runs, or its picker
    /// asks: the community change has not ended before its action.
    fn switch_flow_open(&self, item: &ItemId) -> bool {
        let picking = self
            .aur_pick
            .as_ref()
            .is_some_and(|pick| &pick.item == item && pick.picker.is_asking());
        let flowing = self
            .aur_flow
            .as_ref()
            .is_some_and(|flow| &flow.item == item && (flow.open || self.aur_runs(flow)));
        picking || flowing
    }

    /// A retry of the AUR action of `item`, the app still installed from
    /// another source: the change to the community's again, its question
    /// already answered, so the community version never goes in beside the
    /// installed one.
    pub(super) fn switch_again(&mut self, item: &ItemId) {
        if self.switch.as_ref().is_some_and(Switch::holds) {
            return;
        }
        if let Some(switch) = self.switch_for(item, SourceId::Aur) {
            self.switch_end = None;
            self.switch = Some(Switch {
                stage: Stage::Community {
                    action: None,
                    removal: Removal::NotYet,
                },
                ..switch
            });
        }
    }

    /// Whether action `id` is over: final, or gone from the list.
    pub(super) fn action_over(&self, id: &ActionId) -> bool {
        self.actions
            .get(id)
            .is_none_or(|shown| shown.action.state().is_final())
    }

    /// Whether review `review` is the one on screen.
    pub(super) fn review_open(&self, review: ReviewId) -> bool {
        self.reviews.open().map(review::ReviewState::id) == Some(review)
    }

    /// `switch` ended as `kind`: its line over the page.
    fn switch_ended(&mut self, switch: &Switch, kind: EndKind) {
        self.switch_end = Some(SwitchEnd {
            name: switch.name.clone(),
            kind,
        });
    }
}

/// The official packages of an app: the ones a repository offers.
fn official(offerings: &[crate::catalog::Offering]) -> Vec<PackageName> {
    offerings
        .iter()
        .filter_map(|offering| match &offering.key {
            PackageKey::Pacman {
                repo: Some(_),
                name,
            } => Some(name.clone()),
            _ => None,
        })
        .collect()
}

/// Whether an action that is over left everything as it was, `over`
/// saying how it came to be over: cancelled, its password not given or
/// refused, before any point of no return, so nothing ran as root; or
/// taken out of its lane before it started. An action gone from the list
/// otherwise may have changed anything: never read as untouched. The one
/// rule of a change of version and of the Updates screen's queue.
pub(super) fn untouched(action: Option<&Action>, over: ActionOver) -> bool {
    let Some(action) = action else {
        return over == ActionOver::Unqueued;
    };
    match action.state() {
        ActionState::Cancelled {
            changed: Changed::Nothing,
        } => true,
        ActionState::Failed(Failure::Store(
            StoreErrorKind::Cancelled
            | StoreErrorKind::PasswordDismissed
            | StoreErrorKind::Helper(HelperFailure::AuthFailed),
        )) => !action.marks().ever_critical,
        _ => false,
    }
}

/// How a change's or a queue's action came to be over, for
/// [`StoreApp::switch_after`] and [`StoreApp::queue_after`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ActionOver {
    /// Its end came. `prepares`: the person took another variant on the AUR
    /// sheet while it ran, prepared next.
    Ended { prepares: bool },
    /// Cancelled while queued: taken out of its lane before it started.
    Unqueued,
    /// Found over, or gone from the list, after a message.
    Found,
}

/// What follows the end of a change's action.
enum After {
    /// The app removed: the official version's review opens.
    Install(Vec<PackageName>),
    /// Another variant is prepared for the same change.
    Again,
    /// The change ends, as this.
    End(EndKind),
    /// The other version is installed: the change is over, nothing to say.
    Over,
}
