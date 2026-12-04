//! The characters a text from outside the store (a catalog, an app's
//! metadata, a link) must not bring to the screen: the ones that draw
//! nothing, or reorder or hide what is around them. One list, shared by the
//! link parser, the Flatpak review and its backend summary, and the
//! AppStream reader.

/// The characters that reorder the text around them (embeddings,
/// overrides, isolates, marks). Every one of them is also
/// [`is_invisible`].
pub fn is_bidi_control(c: char) -> bool {
    matches!(
        c,
        '\u{200E}' | '\u{200F}' | '\u{061C}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
    )
}

/// A character that draws nothing or reorders what is around it: a
/// control (C0, DEL and C1), a line or paragraph separator, a bidi control,
/// a zero-width or invisible mark (the soft hyphen, the Mongolian vowel
/// separator, the zero-width space and joiners, the word joiner, the byte
/// order mark), a tag.
pub fn is_invisible(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{ad}'
                | '\u{61c}'
                | '\u{180e}'
                | '\u{200b}'..='\u{200f}'
                | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}'
                | '\u{feff}'
                | '\u{e0000}'..='\u{e007f}'
        )
}
