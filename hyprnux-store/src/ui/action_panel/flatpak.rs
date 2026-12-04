//! What an action's end shows of a Flatpak install that deployed another
//! version than the reviewed one: the permissions the installed
//! version asks for, the « Retirer » button, and in Advanced both commits.
//!
//! **Nothing here removes anything.** The button sends the message of the
//! usual removal review ([`ActionMsg::ReviewFlatpak`] with a removal): the
//! person reads that plan and confirms it there, as for any removal. The app
//! is offered for removal only when the installed version asks for more than
//! the review showed or could not be read; one that asks for nothing more
//! has its line in Advanced and no button.

use crate::actions::outcome::EndText;
use crate::actions::Origin;
use crate::app::Message;
use crate::backend::transaction::Transaction;
use crate::flatpak_argv::FlatpakArgv;
use crate::i18n::I18n;
use crate::ident::{FlatpakInstallation, FlatpakRef, PackageName, RemoteName, Sha256Hex};
use crate::planner::action::{Intent, RemoveMode};
use crate::planner::flatpak_runner::{self, Deployed, NotAsReviewed};
use crate::ui::level::Level;
// The lines of the installed version are drawn as the review draws them.
pub(super) use crate::ui::review::flatpak::draw_line;
use crate::ui::review::flatpak::{Line, Permissions};
use crate::ui::review::ActionMsg;

/// What the line of a commit that was not read says.
const UNKNOWN_COMMIT: &str = "-";

/// The review of the removal a « Retirer » button opens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoveOffer {
    pub label: String,
    pub intent: Intent,
    pub origin: Origin,
    pub remote: RemoteName,
    /// Where the app was installed: its removal is from there.
    pub installation: FlatpakInstallation,
}

/// What the end of a Flatpak install shows below its sentence, in Basic.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Shown {
    /// What the installed version may reach, when it asks for more than the
    /// review showed: one line for each thing, as the review words them.
    pub permissions: Vec<Line>,
    /// « Retirer », when the installed version asks for more or could not
    /// be read.
    pub remove: Option<RemoveOffer>,
}

/// What `end` shows in Basic of the installs that are not as reviewed.
/// `reviewed` is the plan the person confirmed (where the remote of each
/// app is), `origin` what the action is shown under.
pub fn shown(
    end: &EndText,
    reviewed: Option<&Transaction>,
    origin: Option<&Origin>,
    i18n: &I18n,
) -> Shown {
    let mut shown = Shown::default();
    for note in &end.not_as_reviewed {
        if let Deployed::AsksForMore { permissions, .. } = &note.deployed {
            shown
                .permissions
                .extend(Permissions::of(permissions, false, Level::Basic, i18n).lines);
        }
        if shown.remove.is_none() && note.offers_removal() {
            shown.remove = remove_offer(note, reviewed, origin, i18n);
        }
    }
    shown
}

/// The removal review of the app `note` is about: its name from the ref, the
/// remote from the plan that installed it. `None` when either is not there
/// (no button then: a removal never guesses).
fn remove_offer(
    note: &NotAsReviewed,
    reviewed: Option<&Transaction>,
    origin: Option<&Origin>,
    i18n: &I18n,
) -> Option<RemoveOffer> {
    let name = note.reference.id().parse::<PackageName>().ok()?;
    let (remote, installation) = remote_of(reviewed?, &note.reference)?;
    Some(RemoveOffer {
        label: i18n.t(flatpak_runner::REMOVE),
        intent: Intent::Remove(vec![name], RemoveMode::WithOrphans),
        origin: origin?.clone(),
        remote,
        installation,
    })
}

/// The remote `plan` installs `reference` from, and the installation it
/// installs it in.
fn remote_of(
    plan: &Transaction,
    reference: &FlatpakRef,
) -> Option<(RemoteName, FlatpakInstallation)> {
    plan.steps()
        .iter()
        .find_map(|step| match step.flatpak()?.run().unscoped() {
            FlatpakArgv::Install {
                origin,
                reference: installed,
                ..
            } if installed == reference => Some((origin.clone(), step.flatpak()?.run().scope())),
            _ => None,
        })
}

/// Advanced: a version that asks for nothing more says so (Basic has no
/// line for it), and every one gives both commits, the reviewed one and
/// the installed one.
pub fn advanced_lines(end: &EndText, i18n: &I18n) -> Vec<String> {
    let mut lines = Vec::new();
    for note in &end.not_as_reviewed {
        if !note.offers_removal() {
            lines.push(i18n.t(note.text()));
        }
        lines.push(i18n.t_with(
            flatpak_runner::COMMITS,
            &[
                ("reviewed", &note.reviewed.to_hex()),
                ("installed", &installed(note.deployed_commit())),
            ],
        ));
    }
    lines
}

fn installed(commit: Option<Sha256Hex>) -> String {
    commit.map_or_else(|| UNKNOWN_COMMIT.to_string(), Sha256Hex::to_hex)
}

impl RemoveOffer {
    /// The press: the removal's review.
    pub fn press(&self) -> Message {
        Message::Action(ActionMsg::ReviewFlatpak(
            self.intent.clone(),
            self.origin.clone(),
            self.remote.clone(),
            self.installation,
        ))
    }
}
