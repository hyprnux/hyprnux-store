//! The banner of the Flathub offer: what stays over
//! Discover once the card was put aside (« Pas maintenant », or Escape)
//! while Flatpak or Flathub is still missing, so the offer does not vanish
//! for good.
//!
//! One slim line and one button, « Activer ». The button sends exactly what
//! the card's main button sends for the same state ([`main_msg`]): « Activer
//! Flatpak » without Flatpak, Flathub's add otherwise. There is no new
//! message, so no new action and no new privilege: the install without
//! Flatpak still opens the normal review first.
//!
//! The state is plain data ([`Banner`]); the app builds it from the live
//! state of its Flathub flow (`app::flathub_flow`), and [`view`] only draws
//! it. The words are a value ([`Texts`]) so the tests read them without a
//! window. While the work runs the line says so and the button is not
//! drawn; when the last try failed the line says that, in the card's own
//! words, and the button asks again.

use hyprnux_ui::components::{self, AlertVariant};
use hyprnux_ui::icons::IconName;
use hyprnux_ui::theme::HyprnuxTheme;
use iced::Element;

use super::{main_msg, CardVariant, FlathubMsg};
use crate::i18n::{keys, I18n};

/// What the banner shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Banner {
    /// Which offer: the main button's message follows it, as the card's.
    pub variant: CardVariant,
    /// Flatpak is being installed or Flathub added: no button.
    pub busy: bool,
    /// The last try failed: said instead of the invitation.
    pub failed: bool,
}

/// What the banner says, as strings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Texts {
    /// The one line.
    pub line: String,
    /// The button's label; `None` while the work runs.
    pub button: Option<String>,
}

impl Texts {
    pub fn of(banner: &Banner, i18n: &I18n) -> Self {
        let line = if banner.busy {
            banner.variant.busy_key()
        } else if banner.failed {
            banner.variant.failed_key()
        } else {
            keys::WELCOME_BANNER_TEXT
        };
        Self {
            line: i18n.t(line),
            button: (!banner.busy).then(|| i18n.t(keys::WELCOME_BANNER_ENABLE)),
        }
    }

    /// Every text, in the order the banner reads them.
    #[cfg(test)]
    pub fn all(&self) -> Vec<&str> {
        let mut texts = vec![self.line.as_str()];
        texts.extend(self.button.as_deref());
        texts
    }
}

/// Draws `banner`: one line over the page, with « Activer » unless the work
/// runs.
pub fn view<'a>(banner: &Banner, i18n: &I18n, theme: &HyprnuxTheme) -> Element<'a, FlathubMsg> {
    let texts = Texts::of(banner, i18n);
    let variant = if banner.failed && !banner.busy {
        AlertVariant::Warning
    } else {
        AlertVariant::Info
    };
    let icon = if variant == AlertVariant::Warning {
        IconName::Warning
    } else {
        IconName::Storefront
    };
    match &texts.button {
        Some(button) => components::alert_action(
            icon,
            &texts.line,
            variant,
            button,
            main_msg(banner.variant),
            theme,
        ),
        None => components::alert(icon, &texts.line, variant, None, theme),
    }
}

#[cfg(test)]
mod tests;
