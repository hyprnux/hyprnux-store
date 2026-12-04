//! The AUR review: « Vérifier avant de construire », what a person reads
//! and ticks before any AUR package is built.
//!
//! An AUR recipe is code written by volunteers, and what it builds is
//! installed as administrator. So nothing here builds: the sheet shows the
//! recipe's files to read, one tick that says they were read and trusted
//! (one more for each AUR package it needs), and a button that stays off
//! until every file of every package was opened and every rule is met.
//! Every package builds without the network: its opt-in is off in this
//! version ([`BUILD_NETWORK_OPTIN`]).
//! A source the build refuses switches it off with the reason, and nothing
//! the person ticks can lift that. A recipe made for another computer is
//! the one exception: it says so plainly, and builds only when the person
//! ticks « Essayer quand même » for it (`ignore_arch`), a choice offered
//! only while [`BUILD_TRY_ANYWAY`] is on.
//!
//! The pieces, from the data to the window:
//!
//! - [`model`]: what is reviewed (files, sources, dependencies, network),
//!   filled by the recipe parser, untrusted from end to end;
//! - [`text`]: untrusted text made visible and literal;
//! - [`state`]: what was read and ticked, and [`AurReviewState::can_build`],
//!   the one rule of the button;
//! - [`facts`]: the strings, Basic first, the Advanced facts only while open;
//! - [`view`]: the sheet, which only draws the facts and sends [`AurMsg`].
//!
//! The sheet is not wired to the window yet: nothing builds the model from
//! a real recipe, and the helper's build verb does not exist.

pub mod facts;
pub mod model;
pub mod state;
pub mod text;
pub mod view;

use hyprnux_ui::components::CodeBlockAction;

use crate::i18n::I18n;
use model::NodeId;
pub use state::{AurReviewState, Go};

/// Whether the review offers a package's network opt-in. Off in this
/// version: no administrator can forbid the build network yet
/// (`sources.aur.buildNetwork` is not a key of the Store's lock schema), so
/// the tick and its warnings are not drawn, the state never allows the
/// network, and the helper refuses a build that asks for it.
pub const BUILD_NETWORK_OPTIN: bool = false;

/// Whether the review offers « Essayer quand même » for a recipe made for
/// another computer. Off: the local build runs `makepkg` with fixed
/// arguments that never ignore the architecture, so the choice is not drawn
/// and such a recipe says it cannot be built here.
pub const BUILD_TRY_ANYWAY: bool = false;

/// What the sheet's controls send.
#[derive(Debug, Clone)]
pub enum AurMsg {
    /// « Lire » or « Fermer » of a file (package, file).
    Read(NodeId, usize),
    /// What the reader did in the file on screen.
    File(CodeBlockAction),
    /// The copy button of the file on screen.
    Copy(String),
    /// The tick of a package's recipe.
    Trust(NodeId, bool),
    /// The network opt-in of a package (never sent while
    /// [`BUILD_NETWORK_OPTIN`] is off).
    Network(NodeId, bool),
    /// « Essayer quand même » of a package made for another computer.
    TryAnyway(NodeId, bool),
    /// « Voir les détails ».
    ToggleDetails,
    /// « Construire et installer ».
    Build,
    /// Cancel, Escape or a click beside the sheet.
    Close,
}

/// What the app does after a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Build these, once.
    Build(Go),
    /// Write this to the clipboard.
    Copy(String),
    Close,
}

impl AurReviewState {
    /// Applies a message. Only [`AurMsg::Build`] can lead to a build, and
    /// only when [`can_build`](Self::can_build) allows it.
    pub fn update(&mut self, msg: AurMsg, i18n: &I18n) -> Option<Outcome> {
        match msg {
            AurMsg::Read(node, file) => self.read(node, file, i18n),
            AurMsg::File(action) => self.perform(action),
            AurMsg::Copy(code) => return Some(Outcome::Copy(code)),
            AurMsg::Trust(node, on) => self.set_trusted(node, on),
            AurMsg::Network(node, on) => self.set_network(node, on),
            AurMsg::TryAnyway(node, on) => self.set_try_anyway(node, on),
            AurMsg::ToggleDetails => self.toggle_details(),
            AurMsg::Build => return self.confirm().map(Outcome::Build),
            AurMsg::Close => return Some(Outcome::Close),
        }
        None
    }
}

#[cfg(test)]
mod tests;
