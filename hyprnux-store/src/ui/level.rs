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
}
