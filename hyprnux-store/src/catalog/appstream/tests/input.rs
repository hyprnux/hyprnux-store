//! Gzip, bombs, encodings, tokens and sources that fail: input the reader
//! refuses before it reads a component.

use std::io::{self, Read, Write};

use flate2::write::GzEncoder;
use flate2::Compression;

use super::super::input;
use super::*;

// Encodings, gzip and the sources.

fn gzip(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::best());
    encoder.write_all(bytes).unwrap();
    encoder.finish().unwrap()
}

#[test]
fn anything_but_utf8_refuses_the_document() {
    assert!(matches!(
        read(&hostile("latin-1.xml")),
        Err(CollectionError::Encoding)
    ));
    // The same byte with no declaration, and in a gzip'd stream.
    let latin = one("<name>Caf\u{e9}</name>").replace('\u{e9}', "\u{0}");
    let mut bytes = latin.into_bytes();
    let at = bytes.iter().position(|&byte| byte == 0).unwrap();
    bytes[at] = 0xe9;
    assert!(matches!(read(&bytes), Err(CollectionError::Encoding)));
    assert!(matches!(
        read(&gzip(&bytes)),
        Err(CollectionError::Encoding)
    ));
    // Bytes the reader never decodes: an element it does not read, a
    // comment.
    for unread in [&b"<custom\xe9/>"[..], b"<!-- \xe9 -->"] {
        let mut bytes = one("@").into_bytes();
        let at = bytes.iter().position(|&byte| byte == b'@').unwrap();
        bytes.splice(at..at + 1, unread.iter().copied());
        assert!(
            matches!(read(&bytes), Err(CollectionError::Encoding)),
            "{unread:?}"
        );
    }
    // A control character XML forbids.
    let control = one("<name>bell\u{7}</name>");
    assert!(matches!(
        read(control.as_bytes()),
        Err(CollectionError::Encoding)
    ));
    // Another declared encoding, even when the bytes are ASCII.
    let declared = one("").replace("utf-8", "us-ascii");
    assert!(matches!(
        read(declared.as_bytes()),
        Err(CollectionError::Encoding)
    ));
    // UTF-8 with a byte order mark, and a declaration in capitals, are read.
    let bom = format!("\u{feff}{}", one("").replace("utf-8", "UTF-8"));
    assert_eq!(ok(&bom).components.len(), 1);
}

#[test]
fn a_broken_source_or_gzip_stream_refuses_the_document() {
    struct Failing;
    impl Read for Failing {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::other("disk on fire"))
        }
    }
    assert!(matches!(
        parse(Failing, &Origin::default()),
        Err(CollectionError::Io(_))
    ));
    let mut broken = gzip(one("").as_bytes());
    broken[12] ^= 0xff;
    broken.truncate(broken.len() - 8);
    assert!(matches!(read(&broken), Err(CollectionError::Gzip(_))));
    let garbage = [0x1f, 0x8b, 0, 1, 2, 3, 4, 5, 6, 7];
    assert!(matches!(read(&garbage), Err(CollectionError::Gzip(_))));
}

// Every bound on the input.

#[test]
fn a_gzip_bomb_is_refused() {
    // 8 MiB of spaces deflate to a few kilobytes: past the floor, far over
    // the ratio.
    let mut bomb = b"<components>".to_vec();
    bomb.resize(8 * 1024 * 1024, b' ');
    let bomb = gzip(&bomb);
    assert!(bomb.len() < 64 * 1024);
    assert!(matches!(read(&bomb), Err(CollectionError::Bomb)));
    // Under the floor, any ratio is read.
    let mut small = one("").into_bytes();
    small.splice(
        0..0,
        std::iter::repeat_n(b' ', GZIP_RATIO_FLOOR as usize / 2),
    );
    assert_eq!(read(&gzip(&small)).unwrap().components.len(), 1);
}

#[test]
fn a_token_over_its_bound_refuses_the_document() {
    // Up to the bound, a token is read (here a name over its own bound).
    let text = |bytes: usize| one(&format!("<name>{}</name>", "a".repeat(bytes)));
    assert_eq!(
        skip_reason(&text(MAX_TOKEN_BYTES as usize)),
        SkipReason::FieldLength
    );
    // Past it and the reader's buffer, the document is refused.
    let past = MAX_TOKEN_BYTES as usize + 2 * input::READ_BUFFER;
    let long_text = text(past);
    assert!(matches!(
        read(long_text.as_bytes()),
        Err(CollectionError::TokenTooLong)
    ));
    let long_tag = one(&format!("<x a=\"{}\"/>", "a".repeat(past)));
    assert!(matches!(
        read(long_tag.as_bytes()),
        Err(CollectionError::TokenTooLong)
    ));
}
