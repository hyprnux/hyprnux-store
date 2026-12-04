//! An action as the window shows it: one line that says where it is, a bar,
//! its Cancel, and once it is over what came of it, with the next step the
//! person can take (« Réessayer », « Voir le nouveau plan »). The app page
//! shows its app's last action under its button, and the `progress` review
//! under the plan it confirmed.
//!
//! The words are a value ([`Panel`]) the tests read without a window; the
//! rules are plain functions of the action's state, marks and display:
//!
//! - **Cancel** works while the action waits, plans, asks for the password
//!   or runs before its point of no return. Past it (or once a cancel was
//!   answered "too late") it is off and says why: too late, or the cancel
//!   applies when the step ends. While a cancel is under way it is off and
//!   the line says « Annulation… ».
//! - **The line** says, first, that a cancel is under way, then that the
//!   action is past its point of no return (« N’éteignez pas
//!   l’ordinateur »), then that it waits for another installation's lock,
//!   then that the keys must be updated first, then where the action is.
//! - **« Mettre à jour les clés »**, while a root run waits on a keyring
//!   offer: the one button that consents to it, a few words under it, and
//!   in Advanced what the store does, in words. Cancel stays beside it and
//!   declines the offer; nothing is ever consented without the click.
//! - **The end** is [`EndText`]'s. Under a page button that starts the
//!   same update again, a keys failure's « Réessayer » gives way to it
//!   ([`Panel::under_update_button`]): one button for one action. A Flatpak install that deployed another
//!   version than the reviewed one adds what that version may reach and
//!   « Retirer », which opens the usual removal review (`flatpak`, built
//!   with `net`); Advanced adds both commits.
//!
//! The app's buttons follow the same action ([`overlay`]): a ring while it
//! runs, « Installé » once its install is done (until the catalog shows
//! the app installed), « Réessayer » when the end offers it.

use hyprnux_ui::components::{self, AlertVariant};
use hyprnux_ui::icons::IconName;
use hyprnux_ui::primitives::{self, ButtonVariant};
use hyprnux_ui::theme::HyprnuxTheme;
use iced::widget::{column, row};
use iced::{Element, Length};

use crate::actions::fold::Display;
use crate::actions::outcome::EndText;
use crate::actions::{ActionsState, Shown};
use crate::app::Message;
use crate::catalog::snapshot::{Card, Item};
use crate::helper::aur::protocol::AurPhase;
use crate::helper::policy::LOCK_FILES;
use crate::i18n::keys::{self, Key};
use crate::i18n::I18n;
use crate::ident::ActionId;
use crate::planner::action::{ActionState, Failure, Intent, Marks, StoreErrorKind};
use crate::planner::aur_runner::AskId;
use crate::planner::{HelperFailure, Phase};
use crate::ui::level::Level;
use crate::ui::review::{aur_confirm, ActionMsg};

#[cfg(feature = "net")]
mod flatpak;

/// What an action's Cancel is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cancel {
    /// It works.
    Enabled,
    /// It is off, with why when there is more to say than the line above.
    Disabled(Option<Key>),
}

/// The Cancel of an action in `state`; `None` once it is over.
pub fn cancel(state: &ActionState, marks: Marks, display: &Display) -> Option<Cancel> {
    let refused = marks.cancel_refused || display.too_late;
    match state {
        ActionState::Queued
        | ActionState::Planning
        | ActionState::WaitingForPassword
        | ActionState::Running { critical: false }
            if !refused =>
        {
            Some(Cancel::Enabled)
        }
        // Asked already: the line says it is under way.
        ActionState::Cancelling => Some(Cancel::Disabled(None)),
        ActionState::Queued
        | ActionState::Planning
        | ActionState::WaitingForPassword
        | ActionState::Running { .. } => Some(Cancel::Disabled(Some(if marks.cancel_pending {
            keys::ACTION_CANCEL_PENDING
        } else {
            keys::ACTION_CANCEL_TOO_LATE
        }))),
        ActionState::Done { .. } | ActionState::Failed(_) | ActionState::Cancelled { .. } => None,
    }
}

/// The line that says where an action that is not over is; `None` once it
/// is.
pub fn status(state: &ActionState, display: &Display, intent: &Intent) -> Option<Key> {
    Some(match state {
        ActionState::Done { .. } | ActionState::Failed(_) | ActionState::Cancelled { .. } => {
            return None
        }
        ActionState::Cancelling => keys::ACTION_CANCELLING,
        ActionState::Running { critical: true } => keys::ACTION_CRITICAL,
        _ if display.waiting_for_lock => keys::ACTION_WAITING_FOR_LOCK,
        ActionState::WaitingForPassword => keys::ACTION_PASSWORD,
        ActionState::Queued => keys::ACTION_QUEUED,
        ActionState::Planning => keys::ACTION_PHASE_PREPARING,
        ActionState::Running { critical: false } => phase(display.phase, intent),
    })
}

/// The line of an AUR build while it runs (nothing past its point of no
/// return or behind another installation's lock, which say so first): its
/// own phases, or the question it waits on.
fn aur_status(state: &ActionState, display: &Display, i18n: &I18n) -> Option<String> {
    display.aur.as_ref()?;
    match state {
        ActionState::Running { critical: false } if !display.waiting_for_lock => {
            if let Some(phase) = display.local_phase {
                return Some(aur_confirm::local::phase_text(phase, display.asking, i18n));
            }
            Some(aur_confirm::facts::phase_text(
                display
                    .aur_phase
                    .map_or(AurPhase::Preparing, |message| message.phase),
                display.asking,
                i18n,
            ))
        }
        _ => None,
    }
}

/// The words of a phase; applying says what is applied.
fn phase(phase: Option<Phase>, intent: &Intent) -> Key {
    match phase {
        None | Some(Phase::Preparing) => keys::ACTION_PHASE_PREPARING,
        Some(Phase::Downloading) => keys::ACTION_PHASE_DOWNLOADING,
        Some(Phase::Applying) => match intent {
            Intent::Install(_) => keys::ACTION_PHASE_APPLYING_INSTALL,
            Intent::Remove(..) => keys::ACTION_PHASE_APPLYING_REMOVE,
            Intent::Update(_) => keys::ACTION_PHASE_APPLYING_UPDATE,
        },
        Some(Phase::Finishing) => keys::ACTION_PHASE_FINISHING,
    }
}

/// An action's strings.
#[derive(Debug, Clone, PartialEq)]
pub struct Panel {
    pub id: ActionId,
    /// Where it is, while it is not over.
    pub status: Option<String>,
    /// The share downloaded, when known; the bar sweeps without it.
    pub fraction: Option<f32>,
    pub cancel_label: String,
    pub cancel: Option<Cancel>,
    /// Why Cancel is off.
    pub cancel_reason: Option<String>,
    pub end: Option<End>,
    /// The keyring offer the action waits on, with its button.
    pub keyring: Option<KeyringAsk>,
    /// Advanced: the step, the last line of output, what the steps left
    /// to report.
    pub advanced: Vec<String>,
    pub last_line: Option<String>,
}

/// « Mettre à jour les clés » and the few words under it.
#[derive(Debug, Clone, PartialEq)]
pub struct KeyringAsk {
    /// The question the click answers: the one shown.
    pub ask: AskId,
    pub button: String,
    pub hint: String,
}

/// How an action ended, in words.
#[derive(Debug, Clone, PartialEq)]
pub struct End {
    pub text: String,
    pub weight: AlertVariant,
    pub not_recorded: Option<String>,
    pub retry: Option<String>,
    /// The keys could not be updated, were updated then the action
    /// stopped, or may have been: its Retry gives way to the page's own
    /// update button ([`Panel::under_update_button`]).
    pub keys: bool,
    pub see_new_plan: Option<String>,
    /// A Flatpak install that deployed another version than the reviewed
    /// one: what it may reach, and the removal it offers.
    #[cfg(feature = "net")]
    pub flatpak: flatpak::Shown,
}

impl Panel {
    pub fn of(shown: Shown<'_>, i18n: &I18n, level: Level) -> Self {
        let action = shown.action;
        let display = shown.display;
        let (state, marks, intent) = (action.state(), action.marks(), action.intent());
        let cancel = cancel(state, marks, display);
        let end = EndText::of(state, marks, intent, display);
        let keyring = display.keyring_asked(state);
        let mut advanced = Vec::new();
        if level.is_advanced() {
            if keyring.is_some() {
                advanced.push(i18n.t(if display.keyring_repair {
                    keys::PLAN_KEYRING_REPAIR_DETAIL
                } else {
                    keys::PLAN_KEYRING_CONSENT_DETAIL
                }));
            }
            if let (Some((done, total)), None) = (display.step, &end) {
                advanced.push(i18n.t_with(
                    keys::ACTION_DETAIL_STEP,
                    &[
                        ("step", &(done + 1).to_string()),
                        ("total", &total.to_string()),
                    ],
                ));
            }
            if let (Some(aur), None) = (&display.aur, &end) {
                advanced.extend(aur_confirm::facts::advanced_lines(
                    aur,
                    display.aur_phase,
                    display.local_phase,
                    i18n,
                ));
            }
            if let Some(end) = &end {
                advanced.extend(problems(end, i18n));
                advanced.extend(end.detail.map(|key| {
                    if key == keys::ACTION_END_DETAIL_LOCKS_UNUSABLE {
                        i18n.t_with(key, &[("files", &LOCK_FILES.join(", "))])
                    } else {
                        i18n.t(key)
                    }
                }));
                #[cfg(feature = "net")]
                advanced.extend(flatpak::advanced_lines(end, i18n));
            }
        }
        Self {
            id: action.id().clone(),
            status: aur_status(state, display, i18n)
                .or_else(|| keyring.map(|_| i18n.t(keys::PLAN_KEYRING_CONSENT_BASIC)))
                .or_else(|| status(state, display, intent).map(|key| i18n.t(key))),
            fraction: display.fraction(),
            cancel_label: i18n.t(keys::ACTION_VERB_CANCEL),
            cancel,
            cancel_reason: match cancel {
                Some(Cancel::Disabled(Some(key))) => Some(i18n.t(key)),
                _ => None,
            },
            end: end.map(|end| End {
                text: i18n.t(end.basic),
                weight: end.weight,
                not_recorded: end
                    .not_recorded
                    .then(|| i18n.t(keys::ACTION_END_NOT_RECORDED)),
                retry: end.retry.then(|| i18n.t(keys::ACTION_RETRY)),
                keys: keys_failure(state),
                see_new_plan: end.see_new_plan.then(|| i18n.t(keys::ACTION_SEE_NEW_PLAN)),
                #[cfg(feature = "net")]
                flatpak: flatpak::shown(&end, action.reviewed(), shown.origin, i18n),
            }),
            keyring: keyring.map(|ask| KeyringAsk {
                ask,
                button: i18n.t(keys::PLAN_KEYRING_CONSENT_BUTTON),
                hint: i18n.t(keys::PLAN_KEYRING_CONSENT_HINT),
            }),
            advanced,
            last_line: level
                .is_advanced()
                .then(|| display.last_line.clone())
                .flatten(),
        }
    }
}

impl Panel {
    /// The panel under a button of its page that starts the same update
    /// again (« Tout mettre à jour », « Mettre à jour le système »): a keys
    /// failure keeps its sentence and its close button, and its « Réessayer »
    /// gives way to that button. Any other end is left as it is.
    pub fn under_update_button(mut self) -> Self {
        if let Some(end) = self.end.as_mut().filter(|end| end.keys) {
            end.retry = None;
        }
        self
    }
}

/// Whether `state` is a keys failure's end.
fn keys_failure(state: &ActionState) -> bool {
    matches!(
        state,
        ActionState::Failed(Failure::Store(StoreErrorKind::Helper(
            HelperFailure::KeyringNeeded
                | HelperFailure::KeyringUpdated
                | HelperFailure::KeyringUncertain
        )))
    )
}

/// Advanced: the hooks that failed and the files kept aside.
fn problems(end: &EndText, i18n: &I18n) -> Vec<String> {
    let mut lines = Vec::new();
    let hooks = &end.problems.hook_failures;
    if !hooks.is_empty() {
        let numbers: Vec<String> = hooks.iter().map(u32::to_string).collect();
        lines.push(i18n.t_count_with(
            keys::ACTION_END_DETAIL_HOOKS,
            hooks.len() as u64,
            &[("numbers", &numbers.join(", "))],
        ));
    }
    let pacnew = &end.problems.pacnew;
    if !pacnew.is_empty() {
        let paths: Vec<&str> = pacnew.iter().map(|path| path.as_str()).collect();
        lines.push(i18n.t_count_with(
            keys::ACTION_END_DETAIL_PACNEW,
            pacnew.len() as u64,
            &[("paths", &paths.join(", "))],
        ));
    }
    lines
}

fn act(message: ActionMsg) -> Message {
    Message::Action(message)
}

/// Draws `panel`. `sweep` is the moving bar's phase (0 to 1).
pub fn view<'a>(panel: &Panel, sweep: f32, theme: &HyprnuxTheme) -> Element<'a, Message> {
    view_with(panel, sweep, true, theme)
}

/// [`view`], with the end's close button only when `dismissable`: the
/// Activity screen keeps the ends of the session, so a button that lets go
/// of one would do nothing there.
pub fn view_with<'a>(
    panel: &Panel,
    sweep: f32,
    dismissable: bool,
    theme: &HyprnuxTheme,
) -> Element<'a, Message> {
    let sp = theme.spacing();
    let mut lines = column![].spacing(sp.sm).width(Length::Fill);
    if let Some(status) = &panel.status {
        lines = lines.push(match panel.fraction {
            Some(fraction) => primitives::progress_bar(fraction, theme),
            None => primitives::progress_bar_indeterminate(sweep, theme),
        });
        lines = lines.push(primitives::body_secondary(status, theme));
    }
    if let Some(keyring) = &panel.keyring {
        // The one button that consents, Cancel beside it to decline.
        let mut buttons = row![primitives::button(
            keyring.button.clone(),
            ButtonVariant::Primary,
            act(ActionMsg::UpdateKeys(panel.id.clone(), keyring.ask)),
            theme,
        )]
        .spacing(sp.sm);
        if panel.cancel == Some(Cancel::Enabled) {
            buttons = buttons.push(primitives::button(
                panel.cancel_label.clone(),
                ButtonVariant::Secondary,
                act(ActionMsg::Cancel(panel.id.clone())),
                theme,
            ));
        }
        lines = lines.push(buttons);
        lines = lines.push(primitives::caption_secondary(&keyring.hint, theme));
    }
    match (panel.cancel, &panel.cancel_reason) {
        // Beside « Mettre à jour les clés » already.
        (Some(Cancel::Enabled), _) if panel.keyring.is_some() => {}
        (Some(Cancel::Enabled), _) => {
            lines = lines.push(primitives::button(
                panel.cancel_label.clone(),
                ButtonVariant::Secondary,
                act(ActionMsg::Cancel(panel.id.clone())),
                theme,
            ));
        }
        (Some(Cancel::Disabled(_)), Some(reason)) => {
            lines = lines.push(primitives::button_disabled_with_reason(
                panel.cancel_label.clone(),
                ButtonVariant::Secondary,
                reason.clone(),
                theme,
            ));
        }
        (Some(Cancel::Disabled(_)), None) => {
            lines = lines.push(primitives::button_disabled(
                panel.cancel_label.clone(),
                ButtonVariant::Secondary,
                theme,
            ));
        }
        (None, _) => {}
    }
    if let Some(end) = &panel.end {
        let icon = match end.weight {
            AlertVariant::Success => IconName::CheckCircle,
            AlertVariant::Info => IconName::Info,
            AlertVariant::Warning | AlertVariant::Danger => IconName::Warning,
        };
        lines = lines.push(components::alert(
            icon,
            &end.text,
            end.weight,
            dismissable.then(|| act(ActionMsg::Dismiss(panel.id.clone()))),
            theme,
        ));
        if let Some(line) = &end.not_recorded {
            lines = lines.push(primitives::caption_secondary(line, theme));
        }
        #[cfg(feature = "net")]
        for line in &end.flatpak.permissions {
            lines = lines.push(flatpak::draw_line(line, theme));
        }
        let mut buttons = row![].spacing(sp.sm);
        let mut any = false;
        if let Some(label) = &end.retry {
            buttons = buttons.push(primitives::button(
                label.clone(),
                ButtonVariant::Primary,
                act(ActionMsg::Retry(panel.id.clone())),
                theme,
            ));
            any = true;
        }
        if let Some(label) = &end.see_new_plan {
            buttons = buttons.push(primitives::button(
                label.clone(),
                ButtonVariant::Primary,
                act(ActionMsg::SeeNewPlan(panel.id.clone())),
                theme,
            ));
            any = true;
        }
        #[cfg(feature = "net")]
        if let Some(offer) = &end.flatpak.remove {
            buttons = buttons.push(primitives::button(
                offer.label.clone(),
                ButtonVariant::Secondary,
                offer.press(),
                theme,
            ));
            any = true;
        }
        if any {
            lines = lines.push(buttons);
        }
    }
    for line in &panel.advanced {
        lines = lines.push(primitives::caption_secondary(line, theme));
    }
    if let Some(line) = &panel.last_line {
        lines = lines.push(primitives::mono(line, theme));
    }
    lines.into()
}

/// What an app's button shows of its last action.
#[derive(Debug, Clone, PartialEq)]
pub enum Overlay {
    /// The action is not over: a ring, full when the share is known, and on
    /// the page's button where it is.
    Working {
        progress: Option<f32>,
        phase: String,
    },
    /// Its install is done, and the catalog does not show it yet.
    Installed(String),
    /// Its removal is done, and the catalog still shows it installed.
    Removed(String),
    /// It ended with « Réessayer » offered.
    Retry(String),
}

/// What `item`'s buttons show of its last action; `None`: the catalog's
/// own button.
pub fn overlay(actions: &ActionsState, item: &Item, i18n: &I18n) -> Option<Overlay> {
    let shown = actions.of_item(&item.id)?;
    let action = shown.action;
    let (state, intent) = (action.state(), action.intent());
    if let Some(key) = status(state, shown.display, intent) {
        return Some(Overlay::Working {
            progress: shown.display.fraction(),
            phase: i18n.t(key),
        });
    }
    let end = EndText::of(state, action.marks(), intent, shown.display)?;
    match state {
        // Until the catalog's reload shows the app installed (its card is
        // then Open, and the catalog's button is right again).
        ActionState::Done { .. }
            if matches!(intent, Intent::Install(_)) && item.card == Card::Install =>
        {
            Some(Overlay::Installed(i18n.t(keys::ACTION_END_INSTALLED)))
        }
        // Until the reload shows the app gone: nothing is left to open or
        // to remove.
        ActionState::Done { .. } if matches!(intent, Intent::Remove(..)) && item.installed => {
            Some(Overlay::Removed(i18n.t(keys::ACTION_END_REMOVED)))
        }
        _ if end.retry && item.card == Card::Install => {
            Some(Overlay::Retry(i18n.t(keys::ACTION_RETRY)))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests;
