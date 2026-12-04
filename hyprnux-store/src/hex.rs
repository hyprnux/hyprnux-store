//! Bytes in lowercase hex. The root helper's entry points compile this
//! module too (`src/bin/hyprnux-store-helper.rs`).

/// `bytes` in lowercase hex, two digits a byte: the one copy the app and
/// the helper share.
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Fills `out` from exactly `2 * out.len()` lowercase hex digits; `false`,
/// with `out` left as it may be, for any other text (upper case included:
/// a digest is compared as its tools print it).
pub fn fill_lower_hex(text: &str, out: &mut [u8]) -> bool {
    let lower = |b: u8| b.is_ascii_digit() || (b'a'..=b'f').contains(&b);
    if text.len() != out.len() * 2 || !text.bytes().all(lower) {
        return false;
    }
    let nibble = |b: u8| match b {
        b'0'..=b'9' => b - b'0',
        _ => b - b'a' + 10,
    };
    for (byte, pair) in out.iter_mut().zip(text.as_bytes().chunks(2)) {
        *byte = (nibble(pair[0]) << 4) | nibble(pair[1]);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_is_lowercase_and_two_digits_a_byte() {
        assert_eq!(hex(&[]), "");
        assert_eq!(hex(&[0x0a]), "0a");
        let all: Vec<u8> = (0..=255).collect();
        let text = hex(&all);
        assert_eq!(text.len(), 512);
        assert!(text.starts_with("000102"));
        assert!(text.ends_with("fdfeff"));
        assert_eq!(&text[0x7f * 2..0x7f * 2 + 4], "7f80");
        assert!(text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));
    }

    #[test]
    fn lower_hex_fills_exactly_its_length() {
        let mut two = [0u8; 2];
        assert!(fill_lower_hex("0aff", &mut two));
        assert_eq!(two, [0x0a, 0xff]);
        for bad in [
            "0AFF", "0af", "0aff0", "", "0agg", " 0af", "0a\u{0}f", "0aé",
        ] {
            assert!(!fill_lower_hex(bad, &mut two), "{bad:?}");
        }
        let all: Vec<u8> = (0..=255).collect();
        let mut back = [0u8; 256];
        assert!(fill_lower_hex(&hex(&all), &mut back));
        assert_eq!(back.as_slice(), all.as_slice());
        assert!(fill_lower_hex("", &mut []));
    }
}
