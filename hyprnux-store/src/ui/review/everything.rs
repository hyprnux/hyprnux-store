//! « Tout mettre à jour » with the person's Flatpak apps.
//!
//! The press opens one review. While the system waits, it is the system's
//! usual review, and the Flatpak apps' plan is made beside it: a plan of
//! their own, never a step of the system's (it runs as the person, through
//! Flatpak's own runner, never the root helper). With the system up to
//! date, their plan is the review's own. Either way the review lists them
//! by name, says how many wait for their own review (an update that asks
//! for more permissions is never part of « Tout »), and Confirm waits
//! until both plans are made. Nothing runs before Confirm: a confirm then
//! queues the system's plan and the Flatpak apps' one, each in its own
//! lane, each as it was reviewed.

use std::sync::Arc;

use super::facts::{change_row, command_rows, written, Facts, Row, Section};
use super::planning::PlanResult;
use super::{Plan, ReviewId, ReviewState, Reviews};
use crate::actions::Subject;
use crate::backend::transaction::Transaction;
use crate::backend::types::CancelToken;
use crate::i18n::{keys, I18n};
use crate::ident::{FlatpakInstallation, PackageName};

/// The Flatpak apps of a review of everything.
#[derive(Debug)]
pub struct FlatpakPart {
    /// Their plan beside the system's, and what a confirm queues it as;
    /// `None` when theirs is the review's own plan.
    beside: Option<(Subject, Plan)>,
    /// Each app's name as the catalog shows it, by its id.
    names: Vec<(PackageName, String)>,
    /// How many were listed waiting when the review opened.
    listed: usize,
}

impl FlatpakPart {
    /// The Flatpak apps updated beside the system's plan: `subject`'s plan
    /// is made apart.
    pub fn beside(subject: Subject, names: Vec<(PackageName, String)>, listed: usize) -> Self {
        Self {
            beside: Some((subject, Plan::Planning)),
            names,
            listed,
        }
    }

    /// The Flatpak apps as the review's own plan.
    pub fn alone(names: Vec<(PackageName, String)>, listed: usize) -> Self {
        Self {
            beside: None,
            names,
            listed,
        }
    }

    /// Whether their plan beside the system's is still being made: no
    /// confirm until it is.
    pub(super) fn waits(&self) -> bool {
        matches!(self.beside, Some((_, Plan::Planning)))
    }

    fn name_of<'a>(&'a self, id: &'a PackageName) -> &'a str {
        self.names
            .iter()
            .find(|(name, _)| name == id)
            .map_or(id.as_str(), |(_, shown)| shown.as_str())
    }
}

impl Reviews {
    /// Review `id`, the one on screen, updates the person's Flatpak apps
    /// as `part` says. The token that stops the review stops their plan
    /// too. `None` when `id` is not on screen.
    pub fn set_flatpak_updates(&mut self, id: ReviewId, part: FlatpakPart) -> Option<CancelToken> {
        let state = self.open.as_mut().filter(|state| state.id == id)?;
        state.flatpak_updates = Some(part);
        Some(state.cancel.clone())
    }

    /// The Flatpak apps' plan beside review `id`'s arrived: kept when that
    /// review is on screen and waits for it. Whether it was kept.
    pub fn planned_beside(&mut self, id: ReviewId, result: Arc<PlanResult>) -> bool {
        let Some(state) = self.open.as_mut().filter(|state| state.id == id) else {
            return false;
        };
        match &mut state.flatpak_updates {
            Some(FlatpakPart {
                beside: Some((_, plan @ Plan::Planning)),
                ..
            }) => {
                *plan = Plan::Done(result);
                true
            }
            _ => false,
        }
    }

    /// The confirm of review `id`, once its own plan was taken
    /// ([`Reviews::take_confirmed`]): the Flatpak apps' plan beside it,
    /// taken out once. `None` when there is none, or it changes nothing, or
    /// it could not be made (the review said so).
    pub fn take_beside(&mut self, id: ReviewId) -> Option<(Subject, Transaction)> {
        let state = self.open.as_mut().filter(|state| state.id == id)?;
        let (subject, plan) = state.flatpak_updates.as_mut()?.beside.as_mut()?;
        let result = match plan {
            Plan::Done(result) => Arc::clone(result),
            Plan::Planning | Plan::Started(..) => return None,
        };
        *plan = Plan::Started(Arc::clone(&result), None);
        match result.as_ref() {
            Ok(made) if !made.is_empty() => Some((subject.clone(), made.clone())),
            _ => None,
        }
    }
}

impl ReviewState {
    /// The Flatpak apps this review updates too, if any.
    pub fn flatpak_updates(&self) -> Option<&FlatpakPart> {
        self.flatpak_updates.as_ref()
    }
}

/// What `facts` says of `part`: the title of « Tout mettre à jour », the
/// apps by name, how many wait for their own review, their plan being made
/// (no confirm meanwhile) or refused; in Advanced, their plan beside the
/// system's, as any plan's details.
pub(super) fn add(facts: &mut Facts, state: &ReviewState, part: &FlatpakPart, i18n: &I18n) {
    facts.title = i18n.t(keys::UPDATES_ALL);
    let plan = match &part.beside {
        Some((_, plan)) => plan,
        None => &state.plan,
    };
    let result = match plan {
        Plan::Planning if part.beside.is_some() => {
            facts
                .notes
                .push(i18n.t(keys::REVIEW_FLATPAK_UPDATES_PREPARING));
            facts.can_confirm = false;
            return;
        }
        Plan::Planning => return,
        Plan::Done(result) | Plan::Started(result, _) => result,
    };
    let made = match result.as_ref() {
        Ok(made) => made,
        // The review's own plan refused says so already.
        Err(_) if part.beside.is_none() => return,
        Err(error) => {
            facts
                .notes
                .push(i18n.t(keys::REVIEW_FLATPAK_UPDATES_FAILED));
            if let Some(details) = &mut facts.details {
                details.sections.push(Section {
                    heading: Some(i18n.t(keys::UPDATES_GROUP_FLATPAK)),
                    rows: vec![Row::KeyValue(
                        i18n.t(keys::REVIEW_ADVANCED_CAUSE),
                        error.to_string(),
                    )],
                });
            }
            return;
        }
    };
    if !made.is_empty() {
        let names: Vec<&str> = made
            .changes()
            .iter()
            .map(|change| part.name_of(&change.name))
            .collect();
        facts.notes.push(i18n.t_with(
            keys::REVIEW_FLATPAK_UPDATES_APPS,
            &[("names", &names.join(", "))],
        ));
    }
    // The first line counts every update the review makes: the system's
    // and the Flatpak apps' planned beside it.
    if part.beside.is_some() && !made.is_empty() {
        if let Plan::Done(own) | Plan::Started(own, _) = &state.plan {
            if let Ok(system) = own.as_ref() {
                if !system.is_empty() {
                    facts.headline =
                        i18n.t_count(keys::REVIEW_UPDATE_SUMMARY, written(system) + written(made));
                }
            }
        }
    }
    let left = part.listed.saturating_sub(made.changes().len());
    if left > 0 {
        facts
            .notes
            .push(i18n.t_count(keys::REVIEW_FLATPAK_UPDATES_LEFT, left as u64));
    }
    if part.beside.is_some() && !made.is_empty() {
        if let Some(details) = &mut facts.details {
            // Each change says whose installation it is in: its step's.
            let mut rows: Vec<Row> = made
                .changes()
                .iter()
                .enumerate()
                .map(|(at, change)| {
                    let scope = made
                        .steps()
                        .get(at)
                        .and_then(|step| step.flatpak())
                        .map(|step| step.run().scope());
                    match (change_row(change, i18n), scope) {
                        (Row::Change(name, text), Some(scope)) => {
                            let whose = i18n.t(match scope {
                                FlatpakInstallation::User => keys::UPDATES_FLATPAK_MINE,
                                FlatpakInstallation::System => keys::UPDATES_FLATPAK_EVERYONE,
                            });
                            Row::Change(name, format!("{text} · {whose}"))
                        }
                        (row, _) => row,
                    }
                })
                .collect();
            rows.extend(
                made.steps()
                    .iter()
                    .flat_map(|step| command_rows(step, i18n)),
            );
            details.sections.push(Section {
                heading: Some(i18n.t(keys::UPDATES_GROUP_FLATPAK)),
                rows,
            });
        }
    }
}
