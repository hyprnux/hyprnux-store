//! What a review says, as strings: the value the view draws and the tests
//! read. Basic's words come first; the Advanced facts exist only while the
//! details are open, so Basic never carries a command or a name it did not
//! ask for.

use super::{InTheWay, Plan, ReviewId, ReviewState};
use crate::backend::pacman::questions::{Refusal, Stage};
use crate::backend::transaction::{
    ChangeAction, PackageChange, Privilege, Step, Transaction, Warning,
};
use crate::backend::types::BackendError;
use crate::catalog::snapshot::ItemId;
use crate::elevation;
use crate::helper::protocol::Route;
use crate::i18n::keys::{self, Key};
use crate::i18n::I18n;
use crate::ident::ActionId;
use crate::planner::action::Intent;
use crate::planner::StoreError;
use crate::runners::ConfirmBlocked;
use crate::ui::{format, refine};

/// A review's strings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Facts {
    /// The review's number, which its confirm button sends.
    pub id: ReviewId,
    /// « Avant de continuer » over the app's name; a removal says what it
    /// does first, « Retirer VLC » over « Avant de continuer », and so does
    /// the system update, « Mettre à jour le système ».
    pub title: String,
    pub subtitle: String,
    /// What is going to happen, or the wait, or what went wrong.
    pub headline: String,
    /// The plan is still being made.
    pub busy: bool,
    /// The plan could not be made.
    pub failed: bool,
    /// Further plain lines: replacements, removals, the system update, a
    /// restart, where things stand after a failure.
    pub notes: Vec<String>,
    /// The line that says the password will be asked.
    pub password: Option<String>,
    /// « Voir les détails »: offered once the plan is made.
    pub details_title: Option<String>,
    pub details_open: bool,
    /// Only while open.
    pub details: Option<Details>,
    pub cancel: String,
    pub confirm: String,
    /// Whether the confirm button works.
    pub can_confirm: bool,
    /// The confirm button takes something away (a removal): drawn as a
    /// destructive action.
    pub destructive: bool,
    /// Why it does not, when the build is the reason.
    pub reason: Option<String>,
    /// « Tout mettre à jour »: beside Cancel when an update of one app
    /// cannot be made without the whole system's, its button starts the
    /// review of that update.
    pub update_all: Option<String>,
    /// « Voir Firefox »: beside Cancel when a conflict is with an installed
    /// app that has a page, which its button opens (its « Retirer » keeps
    /// its own review).
    pub see_page: Option<(String, ItemId)>,
    /// Confirmed: the review has no buttons any more, and shows this
    /// action as it runs, once queued.
    pub started: Option<Option<ActionId>>,
}

/// The Advanced facts of one plan.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Details {
    pub sections: Vec<Section>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    pub heading: Option<String>,
    pub rows: Vec<Row>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Row {
    /// A name and what is known of it, short.
    KeyValue(String, String),
    /// One change: the package's name, then its version, where it comes
    /// from and its sizes, which wrap when they are long.
    Change(String, String),
    Text(String),
    /// A step's command, exactly as the plan writes it, and who runs it.
    Command {
        runs_as: String,
        command: String,
    },
}

impl Details {
    /// Every text of the details, in order.
    #[cfg(test)]
    pub fn texts(&self) -> Vec<&str> {
        let mut texts = Vec::new();
        for section in &self.sections {
            texts.extend(section.heading.as_deref());
            for row in &section.rows {
                match row {
                    Row::KeyValue(key, value) | Row::Change(key, value) => {
                        texts.extend([key.as_str(), value.as_str()]);
                    }
                    Row::Text(text) => texts.push(text),
                    Row::Command { runs_as, command } => {
                        texts.extend([runs_as.as_str(), command.as_str()]);
                    }
                }
            }
        }
        texts
    }
}

/// What a review is of: its words follow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Install,
    Remove,
    Update,
}

impl Kind {
    fn of(intent: &Intent) -> Self {
        match intent {
            Intent::Install(_) => Self::Install,
            Intent::Remove(..) => Self::Remove,
            Intent::Update(_) => Self::Update,
        }
    }
}

impl Facts {
    /// The strings of `state`. `confirm` is what the build allows
    /// ([`Runners::can_confirm`](crate::runners::Runners::can_confirm)).
    pub fn of(state: &ReviewState, i18n: &I18n, confirm: Result<(), ConfirmBlocked>) -> Self {
        let kind = Kind::of(&state.subject.intent);
        let (title, subtitle, confirm_verb) = match kind {
            Kind::Remove => (
                i18n.t_with(keys::REVIEW_REMOVE_TITLE, &[("name", &state.name)]),
                i18n.t(keys::REVIEW_TITLE),
                keys::ACTION_VERB_REMOVE,
            ),
            Kind::Update => (
                i18n.t(keys::REVIEW_UPDATE_TITLE),
                i18n.t(keys::REVIEW_TITLE),
                keys::ACTION_VERB_UPDATE,
            ),
            Kind::Install => (
                i18n.t(keys::REVIEW_TITLE),
                state.name.clone(),
                keys::ACTION_VERB_INSTALL,
            ),
        };
        let mut facts = Self {
            id: state.id,
            title,
            subtitle,
            headline: String::new(),
            busy: false,
            failed: false,
            notes: Vec::new(),
            password: None,
            details_title: None,
            details_open: state.details_open,
            details: None,
            cancel: i18n.t(keys::ACTION_VERB_CANCEL),
            confirm: i18n.t(confirm_verb),
            can_confirm: false,
            destructive: kind == Kind::Remove,
            reason: None,
            update_all: None,
            see_page: None,
            started: None,
        };
        match &state.plan {
            Plan::Planning => {
                facts.busy = true;
                facts.headline = i18n.t(keys::REVIEW_PREPARING);
            }
            Plan::Done(result) => match result.as_ref() {
                Ok(plan) => facts.plan(plan, kind, &state.name, i18n, confirm),
                Err(error) => facts.refused(error, kind, i18n, state.in_the_way.as_ref()),
            },
            Plan::Started(result, action) => {
                if let Ok(plan) = result.as_ref() {
                    facts.plan(plan, kind, &state.name, i18n, confirm);
                }
                // Confirmed once: nothing is left to confirm or refuse.
                facts.can_confirm = false;
                facts.reason = None;
                facts.started = Some(action.clone());
            }
        }
        #[cfg(feature = "net")]
        if let Some(part) = state.flatpak_updates() {
            super::everything::add(&mut facts, state, part, i18n);
        }
        facts
    }

    fn plan(
        &mut self,
        plan: &Transaction,
        kind: Kind,
        name: &str,
        i18n: &I18n,
        confirm: Result<(), ConfirmBlocked>,
    ) {
        self.details_title = Some(i18n.t(keys::REVIEW_SEE_DETAILS));
        if plan.is_empty() {
            self.headline = i18n.t(match kind {
                Kind::Remove => keys::REVIEW_REMOVE_NOTHING,
                Kind::Update => keys::REVIEW_UPDATE_NOTHING,
                Kind::Install => keys::REVIEW_NOTHING,
            });
        } else {
            // A removal's count is what goes: its names are in the
            // details, never listed again under it.
            self.headline = match kind {
                Kind::Remove => removal_headline(plan, i18n),
                Kind::Update => update_headline(plan, i18n),
                Kind::Install => headline(plan, i18n),
            };
            self.notes = notes(plan, kind, name, i18n);
            self.password = plan
                .steps()
                .iter()
                .any(|step| step.privilege() == Privilege::Root)
                .then(|| i18n.t(keys::REVIEW_PASSWORD));
            match confirm {
                Ok(()) => self.can_confirm = true,
                Err(blocked) => {
                    self.reason = Some(i18n.t(blocked_reason(blocked, kind)));
                }
            }
        }
        if self.details_open {
            self.details = Some(details(plan, i18n, confirm));
        }
    }

    fn refused(
        &mut self,
        error: &StoreError,
        kind: Kind,
        i18n: &I18n,
        in_the_way: Option<&InTheWay>,
    ) {
        self.failed = true;
        self.details_title = Some(i18n.t(keys::REVIEW_SEE_DETAILS));
        // What is known of the refusal: its plain sentence and its facts.
        let mut way_out = None;
        let refusal = match error {
            StoreError::Backend(BackendError::PlanRefused(refusal)) => {
                way_out = self.way_out(refusal, i18n, in_the_way);
                let text = refusal.text(i18n, Stage::Preview);
                Some((text.basic, text.detail))
            }
            StoreError::Backend(BackendError::PartialUpdate) if kind == Kind::Update => {
                self.update_all = Some(i18n.t(keys::REVIEW_UPDATE_ALL));
                Some((
                    i18n.t(keys::REVIEW_UPDATE_PARTIAL),
                    i18n.t(keys::REVIEW_UPDATE_ADVANCED_PARTIAL),
                ))
            }
            StoreError::Backend(BackendError::Protected(protected)) if kind == Kind::Update => {
                Some((
                    i18n.t(keys::REVIEW_UPDATE_PROTECTED),
                    i18n.t_with(
                        match protected.route {
                            Route::OtherRepository => {
                                keys::REVIEW_UPDATE_ADVANCED_PROTECTED_ELSEWHERE
                            }
                            Route::Direct
                            | Route::Dependency
                            | Route::Replacement
                            | Route::Conflict => keys::REVIEW_UPDATE_ADVANCED_PROTECTED_REMOVED,
                        },
                        &[("name", protected.name.as_str())],
                    ),
                ))
            }
            StoreError::Backend(BackendError::Protected(protected)) => Some((
                i18n.t(keys::REVIEW_REMOVE_PROTECTED),
                i18n.t_with(
                    match protected.route {
                        Route::Direct => keys::REVIEW_REMOVE_ADVANCED_PROTECTED_DIRECT,
                        // A removal's plan reaches one no other way.
                        Route::Dependency
                        | Route::Replacement
                        | Route::Conflict
                        | Route::OtherRepository => {
                            keys::REVIEW_REMOVE_ADVANCED_PROTECTED_DEPENDENCY
                        }
                    },
                    &[("name", protected.name.as_str())],
                ),
            )),
            _ => None,
        };
        self.headline = match &refusal {
            Some((basic, _)) => basic.clone(),
            None => i18n.t(keys::REVIEW_FAILED),
        };
        self.notes = way_out
            .into_iter()
            .chain([i18n.t(keys::REVIEW_NOTHING_CHANGED)])
            .collect();
        if self.details_open {
            let row = match refusal {
                Some((_, detail)) => Row::Text(detail),
                None => Row::KeyValue(i18n.t(keys::REVIEW_ADVANCED_CAUSE), error.to_string()),
            };
            self.details = Some(Details {
                sections: vec![Section {
                    heading: None,
                    rows: vec![row],
                }],
            });
        }
    }
}

impl Facts {
    /// What to do about a conflict, in Basic: remove the app in the way
    /// first, with « Voir » to its page; or, for a part of the system, that
    /// the store does not remove it. Never a command.
    fn way_out(
        &mut self,
        refusal: &Refusal,
        i18n: &I18n,
        in_the_way: Option<&InTheWay>,
    ) -> Option<String> {
        let package = refusal.in_the_way()?;
        match in_the_way.filter(|app| app.package == *package) {
            Some(app) => {
                let name = [("b", app.name.as_str())];
                self.see_page = Some((
                    i18n.t_with(keys::PLAN_REFUSED_CONFLICT_SEE, &name),
                    app.id.clone(),
                ));
                Some(i18n.t_with(keys::PLAN_REFUSED_CONFLICT_REMOVE_FIRST, &name))
            }
            None => Some(i18n.t_with(
                keys::PLAN_REFUSED_CONFLICT_SYSTEM_PART,
                &[("b", package.as_str())],
            )),
        }
    }
}

/// The changes that bring something onto the disk: an item installed or
/// brought to a newer version.
pub(super) fn written(plan: &Transaction) -> u64 {
    plan.changes()
        .iter()
        .filter(|change| !matches!(change.action, ChangeAction::Remove { .. }))
        .count() as u64
}

/// « N éléments seront installés · X Mo ». The size is what is downloaded,
/// and is left out when any change does not say its own.
fn headline(plan: &Transaction, i18n: &I18n) -> String {
    let count = written(plan);
    match plan.download_bytes() {
        Some(bytes) => i18n.t_count_with(
            keys::REVIEW_INSTALL_SUMMARY_SIZE,
            count,
            &[("size", &format::size(i18n, bytes))],
        ),
        None => i18n.t_count(keys::REVIEW_INSTALL_SUMMARY, count),
    }
}

/// « N éléments seront retirés · X Mo libérés ». The size is what the
/// removed items take on disk, and is left out when any of them does not
/// say its own.
fn removal_headline(plan: &Transaction, i18n: &I18n) -> String {
    let removed: Vec<&PackageChange> = plan
        .changes()
        .iter()
        .filter(|change| matches!(change.action, ChangeAction::Remove { .. }))
        .collect();
    let count = removed.len() as u64;
    let freed: Option<u64> = removed.iter().map(|change| change.installed_bytes).sum();
    match freed {
        Some(bytes) => i18n.t_count_with(
            keys::REVIEW_REMOVE_SUMMARY_SIZE,
            count,
            &[("size", &format::size(i18n, bytes))],
        ),
        None => i18n.t_count(keys::REVIEW_REMOVE_SUMMARY, count),
    }
}

/// « N mises à jour · X à télécharger ». The size is what is downloaded,
/// and is left out when any change does not say its own.
fn update_headline(plan: &Transaction, i18n: &I18n) -> String {
    let count = written(plan);
    match plan.download_bytes() {
        Some(bytes) => i18n.t_count_with(
            keys::REVIEW_UPDATE_SUMMARY_SIZE,
            count,
            &[("size", &format::size(i18n, bytes))],
        ),
        None => i18n.t_count(keys::REVIEW_UPDATE_SUMMARY, count),
    }
}

/// What a plan says beside its count, in plain words; the names it removes
/// only beside what it installs or updates (a removal's are its count), and
/// what an install of `name` counts when the system is updated with it
/// (« Flatpak et 32 mises à jour du système »).
fn notes(plan: &Transaction, kind: Kind, name: &str, i18n: &I18n) -> Vec<String> {
    let list_removed = kind != Kind::Remove;
    let mut notes = Vec::new();
    for replacement in plan.replacements() {
        notes.push(i18n.t_with(
            keys::PLAN_REPLACES,
            &[
                ("old", replacement.old.as_str()),
                ("new", replacement.new.as_str()),
            ],
        ));
    }
    let removed: Vec<&str> = plan
        .changes()
        .iter()
        .filter(|change| matches!(change.action, ChangeAction::Remove { .. }))
        .map(|change| change.name.as_str())
        .collect();
    if list_removed && !removed.is_empty() {
        notes.push(i18n.t_with(keys::PLAN_REMOVES, &[("names", &removed.join(", "))]));
    }
    let upgrades = plan
        .changes()
        .iter()
        .filter(|change| matches!(change.action, ChangeAction::Upgrade { .. }))
        .count();
    if kind == Kind::Install && upgrades > 0 {
        notes.push(i18n.t_count_with(
            keys::PLAN_WITH_SYSTEM_UPDATES,
            upgrades as u64,
            &[("name", name)],
        ));
    }
    if plan
        .warnings()
        .iter()
        .any(|warning| matches!(warning, Warning::RestartNeeded))
    {
        notes.push(i18n.t(keys::REVIEW_RESTART));
    }
    notes
}

/// One change as a row: its name, then its version, where it comes from and
/// its sizes.
pub(super) fn change_row(change: &PackageChange, i18n: &I18n) -> Row {
    let version = match &change.action {
        ChangeAction::Add { version } => format!("+ {version}"),
        ChangeAction::Upgrade { from, to } => format!("{from} → {to}"),
        ChangeAction::Remove { version } => format!("− {version}"),
    };
    let mut parts = vec![version];
    if let Some(origin) = &change.origin {
        parts.push(origin.to_string());
    }
    if let Some(bytes) = change.download_bytes {
        parts.push(format!("↓ {}", format::size(i18n, bytes)));
    }
    if let Some(bytes) = change.installed_bytes {
        parts.push(format::size(i18n, bytes));
    }
    Row::Change(change.name.to_string(), parts.join(" · "))
}

/// Why the confirm is off, in Basic words. A missing helper reads the same
/// for a removal, an update and an install: all go through it.
fn blocked_reason(blocked: ConfirmBlocked, kind: Kind) -> Key {
    match (blocked, kind) {
        (ConfirmBlocked::NoRunner, Kind::Remove) => keys::REVIEW_REMOVE_BLOCKED,
        (ConfirmBlocked::NoRunner, Kind::Update) => keys::REVIEW_UPDATE_BLOCKED,
        (ConfirmBlocked::NoRunner, Kind::Install) => keys::REVIEW_BLOCKED_BASIC,
        (ConfirmBlocked::NoHelper, _) => keys::REVIEW_BLOCKED_NO_HELPER_BASIC,
    }
}

/// Why the confirm is off, in Advanced words.
fn blocked_detail(blocked: ConfirmBlocked) -> Key {
    match blocked {
        ConfirmBlocked::NoRunner => keys::REVIEW_BLOCKED_DETAIL,
        ConfirmBlocked::NoHelper => keys::REVIEW_BLOCKED_NO_HELPER_DETAIL,
    }
}

/// A step of a plan as Advanced shows it: who runs it and its command, then
/// under it each command that really runs ([`Step::details`]) when those
/// differ from the line a person could copy (a Flatpak install is started as
/// its download alone and its deployment alone, never as that line).
pub fn command_rows(step: &Step, i18n: &I18n) -> Vec<Row> {
    let runs_as = i18n.t(match step.privilege() {
        Privilege::Root => keys::REVIEW_ADVANCED_RUNS_AS_ROOT,
        Privilege::User => keys::REVIEW_ADVANCED_RUNS_AS_USER,
    });
    // As the plan writes it, never put together again here.
    let command = step.display_for_reading();
    let runs: Vec<String> = step
        .details()
        .into_iter()
        .filter(|line| *line != command)
        .collect();
    let mut rows = vec![Row::Command {
        runs_as: runs_as.clone(),
        command,
    }];
    rows.extend(runs.into_iter().map(|command| Row::Command {
        runs_as: runs_as.clone(),
        command,
    }));
    rows
}

/// The Advanced facts of `plan`.
fn details(plan: &Transaction, i18n: &I18n, confirm: Result<(), ConfirmBlocked>) -> Details {
    let mut sections = vec![
        Section {
            heading: Some(i18n.t(keys::REVIEW_ADVANCED_CHANGES)),
            rows: plan
                .changes()
                .iter()
                .map(|change| change_row(change, i18n))
                .collect(),
        },
        Section {
            heading: None,
            rows: vec![
                Row::KeyValue(
                    i18n.t(keys::REVIEW_ADVANCED_SOURCE),
                    refine::source_name(i18n, plan.source()),
                ),
                Row::KeyValue(
                    i18n.t(keys::REVIEW_ADVANCED_STATE),
                    plan.fingerprint().short_hex(),
                ),
            ],
        },
    ];
    // How much more (or less) the disk holds once it ran, when known.
    if let Some(delta) = plan.installed_delta() {
        let sign = if delta < 0 { "−" } else { "+" };
        sections[1].rows.push(Row::KeyValue(
            i18n.t(keys::REVIEW_ADVANCED_DISK),
            format!("{sign}{}", format::size(i18n, delta.unsigned_abs())),
        ));
    }
    let warnings: Vec<Row> = plan
        .warnings()
        .iter()
        .filter_map(|warning| match warning {
            Warning::RestartNeeded => None,
            Warning::NewPermissions(name) => Some(Row::Text(i18n.t_with(
                keys::REVIEW_ADVANCED_WARNING_NEW_PERMISSIONS,
                &[("name", name.as_str())],
            ))),
            Warning::ProtectedPackage(name) => Some(Row::Text(i18n.t_with(
                keys::REVIEW_ADVANCED_WARNING_PROTECTED,
                &[("name", name.as_str())],
            ))),
        })
        .collect();
    if !warnings.is_empty() {
        sections.push(Section {
            heading: None,
            rows: warnings,
        });
    }
    let commands: Vec<Row> = plan
        .steps()
        .iter()
        .flat_map(|step| command_rows(step, i18n))
        .collect();
    if !commands.is_empty() {
        sections.push(Section {
            heading: Some(i18n.t(keys::REVIEW_ADVANCED_COMMAND)),
            rows: commands,
        });
    }
    // The root helper each run goes to, and what it is asked: the verb and
    // the names it gets, exactly as the request carries them.
    for run in plan.steps().iter().filter_map(|step| step.helper_run()) {
        let expected = run.expected();
        let mut request = vec![expected.verb()];
        request.extend(expected.targets().iter().map(String::as_str));
        sections.push(Section {
            heading: Some(i18n.t(keys::REVIEW_ADVANCED_HELPER)),
            rows: vec![
                Row::Command {
                    runs_as: i18n.t(keys::REVIEW_ADVANCED_RUNS_AS_ROOT),
                    command: elevation::entry_point(run.family()).display().to_string(),
                },
                Row::KeyValue(
                    i18n.t(keys::REVIEW_ADVANCED_HELPER_REQUEST),
                    request.join(" "),
                ),
            ],
        });
    }
    if let Err(blocked) = confirm {
        sections.push(Section {
            heading: None,
            rows: vec![Row::Text(i18n.t(blocked_detail(blocked)))],
        });
    }
    Details { sections }
}
