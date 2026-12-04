//! The AUR flow of one app: Install on its page, the review of its recipe,
//! then the two questions of its action, the build's plan and the install.
//!
//! 1. Install first shows a plain warning when
//!    `sources.aur.confirmEachInstall` is on (nothing is downloaded until
//!    Continue), takes the variant the page's picker chooses
//!    ([`crate::ui::variant_picker`]; it asks when none is), opens the sheet
//!    and prepares that variant's review off the UI thread ([`prepare`]):
//!    the recipe of every package fetched and read, checked against
//!    pacman's sync databases.
//! 2. The review (s3's sheet, `ui::review::aur`) is read and ticked. Its
//!    build press takes the reviewed files again: a file that changed
//!    since stops everything, and the review is prepared again under
//!    « La recette a changé depuis votre lecture ».
//! 3. The build and its install run as one action through the local
//!    runner ([`local`]): the repository items the recipes need are asked
//!    first ([`local::DepsFacts`]), each package is built under the
//!    person's own account, then what was built is shown ([`local::PackageFacts`]:
//!    name, version, fingerprint, the root-scripts line) before any
//!    authentication. Closing the sheet while it asks answers Cancel.
//!
//! The state ([`state`]) and the strings ([`facts`]) are plain values, so
//! the tests read what the window says without one; [`view`] only draws.

pub mod facts;
pub mod local;
pub mod prepare;
pub mod state;
pub mod view;

use crate::catalog::community::VariantKind;
use crate::catalog::snapshot::ItemId;
use crate::ident::ActionId;
use crate::planner::aur_runner::AurAnswer;
use crate::ui::review::aur::AurMsg;
use crate::ui::variant_picker::PickerMsg;
use prepare::PrepareResult;

/// What the flow's sheet and its prepare send.
#[derive(Debug, Clone)]
pub enum AurFlowMsg {
    /// The variant picker of this AUR app's page: its segments, its
    /// Install and its question.
    Picker(ItemId, PickerMsg),
    /// Another variant of the flow's app, offered by its sheet.
    Variant(VariantKind),
    /// The prepare numbered so answered.
    Prepared(u64, PrepareResult),
    /// The review sheet's controls.
    Review(AurMsg),
    /// « Continuer » on the warning shown before anything is downloaded.
    Proceed,
    /// « Voir les détails » of a question.
    ToggleDetails,
    /// The answer to the question action `ActionId` waits on.
    Answer(ActionId, AurAnswer),
    /// « Réessayer » after a prepare that failed.
    Retry,
    /// Cancel, Escape or a click beside the sheet.
    Close,
    /// The sheet finished sliding out.
    Closed,
}

#[cfg(test)]
pub(crate) mod tests;
