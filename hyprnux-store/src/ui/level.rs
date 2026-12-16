//! The disclosure level a screen is drawn at (`docs/ux-disclosure.md`):
//! Basic, or Advanced, which only adds facts.
//!
//! The level is Settings' `showAdvanced` key, read and followed by
//! `settings_level` (or a debug build's `--qa-level`, fixed). Screens take
//! a [`Level`] and never look anywhere else.

/// Basic or Advanced: exactly two, and no third.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Level {
    #[default]
    Basic,
    Advanced,
}

impl Level {
    pub fn is_advanced(self) -> bool {
        self == Self::Advanced
    }

    /// Whether the AUR's apps, once shown, appear in a search at this
    /// level: Advanced always, Basic only while installing from the AUR is
    /// on (`aur_on`: `sources.aur.enabled`).
    pub fn sees_community(self, aur_on: bool) -> bool {
        self.is_advanced() || aur_on
    }
}
