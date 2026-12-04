//! The store's keyboard shortcuts.
//!
//! | Keys | Does |
//! |------|------|
//! | `/`, Ctrl+K, Ctrl+F | focus the search field |
//! | Alt+Left, Alt+Right | Back, Forward |
//! | Ctrl+1, Ctrl+2, Ctrl+3 | Discover, Updates, Installed |
//! | Escape | clears the search |
//!
//! The digits are matched by their physical key, so they work on a layout
//! whose digit row needs Shift (AZERTY); the letters by their Latin value,
//! so they work on a layout that is not Latin. Tab and Shift+Tab, Enter in
//! the search field and the arrows in a grid are not here: they belong to
//! the focus system and to the field.

use iced::keyboard::key::{Code, Named, Physical};
use iced::keyboard::{Key, Modifiers};

use super::history::Route;

/// What a shortcut asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shortcut {
    FocusSearch,
    Back,
    Forward,
    /// Go to one of the main screens.
    Open(MainScreen),
    /// Escape: clear the search.
    Escape,
}

/// The screens Ctrl+1, Ctrl+2 and Ctrl+3 open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MainScreen {
    Discover,
    Updates,
    Installed,
}

impl MainScreen {
    pub fn route(self) -> Route {
        match self {
            MainScreen::Discover => Route::Discover,
            MainScreen::Updates => Route::Updates,
            MainScreen::Installed => Route::Installed,
        }
    }
}

impl Shortcut {
    /// The shortcut a key press is, if any.
    pub fn of(key: &Key, physical: Physical, modifiers: Modifiers) -> Option<Self> {
        let only_ctrl = modifiers.control() && !modifiers.alt() && !modifiers.logo();
        let only_alt = modifiers.alt() && !modifiers.control() && !modifiers.logo();
        if only_alt && !modifiers.shift() {
            return match key {
                Key::Named(Named::ArrowLeft) => Some(Self::Back),
                Key::Named(Named::ArrowRight) => Some(Self::Forward),
                _ => None,
            };
        }
        if only_ctrl && !modifiers.shift() {
            if let Physical::Code(code) = physical {
                let screen = match code {
                    Code::Digit1 => Some(MainScreen::Discover),
                    Code::Digit2 => Some(MainScreen::Updates),
                    Code::Digit3 => Some(MainScreen::Installed),
                    _ => None,
                };
                if let Some(screen) = screen {
                    return Some(Self::Open(screen));
                }
            }
            return match key.to_latin(physical) {
                Some('k' | 'f') => Some(Self::FocusSearch),
                _ => None,
            };
        }
        if modifiers.control() || modifiers.alt() || modifiers.logo() {
            return None;
        }
        match key {
            Key::Named(Named::Escape) => Some(Self::Escape),
            // Shift is allowed: on some layouts the slash needs it.
            Key::Character(text) if text.as_str() == "/" => Some(Self::FocusSearch),
            _ => None,
        }
    }

    /// Whether the key is plain (no Ctrl or Alt): a text field must be able
    /// to take it for itself, so it only counts when nothing claimed it.
    pub fn is_plain_key(modifiers: Modifiers) -> bool {
        !(modifiers.control() || modifiers.alt() || modifiers.logo())
    }

    /// The shortcut a window event is, given whether a widget `status`
    /// claimed it. A plain key a widget took (a letter typed in the search
    /// field, Escape that closes a menu) is not a shortcut; Ctrl and Alt
    /// combinations always are.
    pub fn from_event(event: iced::Event, status: iced::event::Status) -> Option<Self> {
        let iced::Event::Keyboard(iced::keyboard::Event::KeyPressed {
            key,
            physical_key,
            modifiers,
            ..
        }) = event
        else {
            return None;
        };
        let shortcut = Self::of(&key, physical_key, modifiers)?;
        let claimed = status == iced::event::Status::Captured;
        (!claimed || !Self::is_plain_key(modifiers)).then_some(shortcut)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iced::keyboard::key::Code;

    fn chr(text: &str) -> Key {
        Key::Character(text.into())
    }

    fn of(key: Key, code: Code, modifiers: Modifiers) -> Option<Shortcut> {
        Shortcut::of(&key, Physical::Code(code), modifiers)
    }

    #[test]
    fn the_search_field_is_focused_by_slash_ctrl_k_and_ctrl_f() {
        let focus = Some(Shortcut::FocusSearch);
        assert_eq!(of(chr("/"), Code::Slash, Modifiers::empty()), focus);
        assert_eq!(of(chr("/"), Code::Slash, Modifiers::SHIFT), focus);
        assert_eq!(of(chr("k"), Code::KeyK, Modifiers::CTRL), focus);
        assert_eq!(of(chr("f"), Code::KeyF, Modifiers::CTRL), focus);
        // Not with another modifier, and not another letter.
        assert_eq!(
            of(chr("k"), Code::KeyK, Modifiers::CTRL | Modifiers::ALT),
            None
        );
        assert_eq!(of(chr("k"), Code::KeyK, Modifiers::empty()), None);
        assert_eq!(of(chr("g"), Code::KeyG, Modifiers::CTRL), None);
    }

    #[test]
    fn a_letter_of_another_alphabet_is_found_by_its_key() {
        // A Cyrillic layout: the character is not Latin, the key is K.
        assert_eq!(
            of(chr("л"), Code::KeyK, Modifiers::CTRL),
            Some(Shortcut::FocusSearch)
        );
    }

    #[test]
    fn alt_arrows_go_back_and_forward() {
        let arrow = |named| of(Key::Named(named), Code::ArrowLeft, Modifiers::ALT);
        assert_eq!(arrow(Named::ArrowLeft), Some(Shortcut::Back));
        assert_eq!(arrow(Named::ArrowRight), Some(Shortcut::Forward));
        assert_eq!(arrow(Named::ArrowUp), None);
        // The bare arrows belong to the text and the grids.
        assert_eq!(
            of(
                Key::Named(Named::ArrowLeft),
                Code::ArrowLeft,
                Modifiers::empty()
            ),
            None
        );
        assert_eq!(
            of(
                Key::Named(Named::ArrowLeft),
                Code::ArrowLeft,
                Modifiers::CTRL
            ),
            None
        );
    }

    #[test]
    fn ctrl_digits_open_the_main_screens_by_their_physical_key() {
        let open = |code| of(chr("&"), code, Modifiers::CTRL);
        assert_eq!(
            open(Code::Digit1),
            Some(Shortcut::Open(MainScreen::Discover))
        );
        assert_eq!(
            open(Code::Digit2),
            Some(Shortcut::Open(MainScreen::Updates))
        );
        assert_eq!(
            open(Code::Digit3),
            Some(Shortcut::Open(MainScreen::Installed))
        );
        assert_eq!(open(Code::Digit4), None);
        assert_eq!(MainScreen::Discover.route(), Route::Discover);
        assert_eq!(MainScreen::Updates.route(), Route::Updates);
        assert_eq!(MainScreen::Installed.route(), Route::Installed);
        assert_eq!(of(chr("1"), Code::Digit1, Modifiers::empty()), None);
    }

    /// Ctrl+1 opens Discover, Ctrl+2 Updates and Ctrl+3 Installed; Ctrl+4
    /// opens nothing.
    #[test]
    fn ctrl_digits_open_discover_updates_and_installed_and_leave_four_free() {
        let route_of = |code| match of(chr("&"), code, Modifiers::CTRL) {
            Some(Shortcut::Open(screen)) => Some(screen.route()),
            _ => None,
        };
        assert_eq!(route_of(Code::Digit1), Some(Route::Discover));
        assert_eq!(route_of(Code::Digit2), Some(Route::Updates));
        assert_eq!(route_of(Code::Digit3), Some(Route::Installed));
        assert_eq!(route_of(Code::Digit4), None);
    }

    #[test]
    fn escape_is_the_shortcut_only_without_modifiers() {
        let escape = Key::Named(Named::Escape);
        assert_eq!(
            of(escape.clone(), Code::Escape, Modifiers::empty()),
            Some(Shortcut::Escape)
        );
        assert_eq!(of(escape, Code::Escape, Modifiers::CTRL), None);
    }

    fn press(key: Key, code: Code, modifiers: Modifiers) -> iced::Event {
        iced::Event::Keyboard(iced::keyboard::Event::KeyPressed {
            key: key.clone(),
            modified_key: key,
            physical_key: Physical::Code(code),
            location: iced::keyboard::Location::Standard,
            modifiers,
            text: None,
            repeat: false,
        })
    }

    #[test]
    fn a_plain_key_a_widget_took_is_not_a_shortcut_but_a_ctrl_chord_is() {
        use iced::event::Status::{Captured, Ignored};
        let slash = || press(chr("/"), Code::Slash, Modifiers::empty());
        assert_eq!(
            Shortcut::from_event(slash(), Ignored),
            Some(Shortcut::FocusSearch)
        );
        // Typed into the search field: the slash is text.
        assert_eq!(Shortcut::from_event(slash(), Captured), None);
        let chord = || press(chr("k"), Code::KeyK, Modifiers::CTRL);
        assert_eq!(
            Shortcut::from_event(chord(), Captured),
            Some(Shortcut::FocusSearch)
        );
        assert_eq!(
            Shortcut::from_event(chord(), Ignored),
            Some(Shortcut::FocusSearch)
        );
        // Not a key press at all.
        let moved = iced::Event::Mouse(iced::mouse::Event::CursorLeft);
        assert_eq!(Shortcut::from_event(moved, Ignored), None);
    }

    #[test]
    fn only_a_key_without_ctrl_or_alt_gives_way_to_a_text_field() {
        assert!(Shortcut::is_plain_key(Modifiers::empty()));
        assert!(Shortcut::is_plain_key(Modifiers::SHIFT));
        assert!(!Shortcut::is_plain_key(Modifiers::CTRL));
        assert!(!Shortcut::is_plain_key(Modifiers::ALT));
    }
}
