//! The variants of one AUR app, on its page: which one « Installer » takes.
//!
//! An app the community offers in several variants
//! ([`AurEntry`](crate::catalog::community::AurEntry)) shows one segment per
//! variant it has, in [`VariantKind`] order: « Binaire de l’auteur »,
//! « Construire sur l’ordinateur », « Version de développement ». The
//! segment preselected is the one [`install_choice`] takes with the
//! person's preference (`sources.aur.preferredVariant`); a click on another
//! segment chooses it instead. An app with a single variant shows no
//! segments. While the author's binary is the one « Installer » would take,
//! a note under the segments says it is a prebuilt binary, not built on
//! this computer, its source not reviewed. Advanced names the package
//! the chosen variant installs.
//!
//! « Installer » never refuses: with no segment chosen (the preference is
//! not a variant the app has), it opens a question with one button per
//! variant and « Annuler ». Picking one there chooses it and installs it;
//! « Annuler », Escape or a click beside the question closes it and
//! installs nothing.
//!
//! What a pick gives the caller is a [`VariantKind`] only: the caller finds
//! its package with
//! [`AurEntry::variant`](crate::catalog::community::AurEntry::variant) and
//! goes on to the plan, which always shows, with the kind on it. The state
//! is plain data; [`view`](VariantPicker::view) and
//! [`question`](VariantPicker::question) only draw it, in the picker's own
//! [`PickerMsg`], which the caller maps into its message.

use hyprnux_ui::components;
use hyprnux_ui::primitives::{self, ButtonVariant};
use hyprnux_ui::theme::{HeadingLevel, HyprnuxTheme};
use iced::widget::{column, row, Space};
use iced::{Element, Length};

use crate::catalog::community::variant::{install_choice, Choice};
use crate::catalog::community::{AurEntry, VariantKind};
use crate::catalog::PackageKey;
use crate::i18n::{keys, I18n, Key};

/// The widest the question's panel is.
const PANEL_WIDTH: f32 = 440.0;

/// The variants of one app and the one « Installer » takes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VariantPicker {
    /// The kinds the app has, in [`VariantKind`] order.
    kinds: Vec<VariantKind>,
    /// The package of each kind, in the same order.
    names: Vec<String>,
    /// The kind « Installer » takes: the preferred one or the only one at
    /// first, then the person's click. `None`: « Installer » asks.
    chosen: Option<VariantKind>,
    /// Whether the question is on screen.
    asking: bool,
}

/// What the segments, « Installer » and the question send.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickerMsg {
    /// A segment was clicked: that kind is chosen, nothing is installed.
    Choose(VariantKind),
    /// « Installer »: the chosen kind is installed, or the question opens.
    Install,
    /// A button of the question: that kind is chosen and installed.
    Pick(VariantKind),
    /// « Annuler », Escape or a click beside the question: it closes.
    Dismiss,
}

impl VariantPicker {
    /// The picker of `entry`, its segment preselected by [`install_choice`]
    /// with `preferred` (`sources.aur.preferredVariant`).
    pub fn new(entry: &AurEntry, preferred: VariantKind) -> Self {
        let chosen = match install_choice(entry, preferred) {
            Choice::Variant(variant) => Some(variant.kind),
            Choice::Ask(_) => None,
        };
        Self {
            kinds: entry.variants().map(|variant| variant.kind).collect(),
            names: entry
                .variants()
                .map(|variant| match &variant.offering.key {
                    PackageKey::Aur { name } => name.to_string(),
                    _ => String::new(),
                })
                .collect(),
            chosen,
            asking: false,
        }
    }

    /// The kinds the app has, in [`VariantKind`] order.
    #[cfg_attr(not(test), expect(dead_code))] // only its tests read it
    pub fn kinds(&self) -> &[VariantKind] {
        &self.kinds
    }

    /// The kind « Installer » takes now; `None` when it asks.
    pub fn chosen(&self) -> Option<VariantKind> {
        self.chosen
    }

    /// Whether the question is on screen, and takes the keyboard.
    pub fn is_asking(&self) -> bool {
        self.asking
    }

    /// Applies `msg`. Returns the kind to install when the person installs
    /// one, by « Installer » or by the question; `None` otherwise.
    pub fn update(&mut self, msg: PickerMsg) -> Option<VariantKind> {
        match msg {
            PickerMsg::Choose(kind) | PickerMsg::Pick(kind) if !self.kinds.contains(&kind) => None,
            PickerMsg::Choose(kind) => {
                self.chosen = Some(kind);
                None
            }
            PickerMsg::Install => {
                self.asking = self.chosen.is_none();
                self.chosen
            }
            PickerMsg::Pick(kind) => {
                if !self.asking {
                    return None;
                }
                self.asking = false;
                self.chosen = Some(kind);
                Some(kind)
            }
            PickerMsg::Dismiss => {
                self.asking = false;
                None
            }
        }
    }

    /// What Escape sends: it closes the question, and is nothing else here.
    pub fn on_escape(&self) -> Option<PickerMsg> {
        self.asking.then_some(PickerMsg::Dismiss)
    }

    /// The segments, `(kind, chosen)` in [`VariantKind`] order; none for an
    /// app with a single variant.
    pub fn segments(&self) -> Vec<(VariantKind, bool)> {
        if self.kinds.len() < 2 {
            return Vec::new();
        }
        self.kinds
            .iter()
            .map(|&kind| (kind, self.chosen == Some(kind)))
            .collect()
    }

    /// The note under the segments: the author's binary's, while it is the
    /// one « Installer » takes.
    pub fn note(&self) -> Option<Key> {
        (self.chosen == Some(VariantKind::Binary)).then_some(keys::VARIANT_BINARY_NOTE)
    }

    /// The package the chosen kind installs.
    pub fn package(&self) -> Option<&str> {
        let at = self
            .kinds
            .iter()
            .position(|kind| Some(*kind) == self.chosen)?;
        self.names.get(at).map(String::as_str)
    }

    /// The segments and the note, for the app page, and in `advanced` the
    /// package chosen; empty for an app with a single variant that is not
    /// the author's binary, in Basic.
    pub fn view<'a>(
        &self,
        i18n: &I18n,
        theme: &HyprnuxTheme,
        advanced: bool,
    ) -> Element<'a, PickerMsg> {
        let sp = theme.spacing();
        let segments = self.segments();
        let mut content = column![].spacing(sp.xs);
        if !segments.is_empty() {
            content = content
                .push(primitives::caption(&i18n.t(keys::VARIANT_LABEL), theme))
                .push(primitives::segmented_control(
                    segments
                        .into_iter()
                        .map(|(kind, chosen)| {
                            (
                                None,
                                i18n.t(kind_key(kind)),
                                chosen,
                                PickerMsg::Choose(kind),
                            )
                        })
                        .collect(),
                    theme,
                ));
        }
        if let Some(note) = self.note() {
            content = content.push(primitives::caption(&i18n.t(note), theme));
        }
        if let Some(name) = self.package().filter(|_| advanced) {
            let line = i18n.t_with(keys::VARIANT_ADVANCED_PACKAGE, &[("name", name)]);
            content = content.push(primitives::caption(&line, theme));
        }
        content.into()
    }

    /// The question, while it is on screen: for the caller to put over the
    /// page with `components::modal_overlay_maybe`, [`PickerMsg::Dismiss`]
    /// as its dismiss.
    pub fn question<'a>(
        &self,
        i18n: &I18n,
        theme: &HyprnuxTheme,
    ) -> Option<Element<'a, PickerMsg>> {
        if !self.asking {
            return None;
        }
        let sp = theme.spacing();
        let picks = self
            .kinds
            .iter()
            .fold(column![].spacing(sp.sm), |picks, &kind| {
                picks.push(primitives::button(
                    i18n.t(kind_key(kind)),
                    ButtonVariant::Secondary,
                    PickerMsg::Pick(kind),
                    theme,
                ))
            });
        let cancel = row![
            Space::new().width(Length::Fill),
            primitives::button(
                i18n.t(keys::VARIANT_ASK_CANCEL),
                ButtonVariant::Secondary,
                PickerMsg::Dismiss,
                theme,
            ),
        ];
        Some(components::dialog_panel(
            column![
                primitives::heading(&i18n.t(keys::VARIANT_ASK_TITLE), HeadingLevel::Small, theme),
                primitives::body(&i18n.t(keys::VARIANT_ASK_BODY), theme),
                picks,
                cancel,
            ]
            .spacing(sp.md),
            PANEL_WIDTH,
            theme,
        ))
    }
}

/// The name of `kind` on its segment and in the question.
pub fn kind_key(kind: VariantKind) -> Key {
    match kind {
        VariantKind::Binary => keys::VARIANT_KIND_BINARY,
        VariantKind::Build => keys::VARIANT_KIND_BUILD,
        VariantKind::Nightly => keys::VARIANT_KIND_NIGHTLY,
    }
}

#[cfg(test)]
mod tests;
