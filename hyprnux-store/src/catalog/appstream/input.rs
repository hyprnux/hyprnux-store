//! The bytes the XML reader sees: gzip recognised by its magic bytes, then
//! one guard over the decompressed stream that holds the document-level
//! bounds as the bytes go by, so no bound waits for the reader to finish a
//! token.
//!
//! The guard stops with an I/O error and records why ([`Stop`]); the parser
//! reads the reason back to tell a truncation from a refusal.

use std::cell::Cell;
use std::io::{self, Read};
use std::rc::Rc;

use flate2::read::MultiGzDecoder;

use super::{GZIP_RATIO_FLOOR, MAX_DECOMPRESSED_BYTES, MAX_GZIP_RATIO, MAX_TOKEN_BYTES};

/// The XML reader's buffer: what it may hold beyond the token it reads.
pub(super) const READ_BUFFER: usize = 64 * 1024;

/// Why the guard stopped the stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Stop {
    /// [`MAX_DECOMPRESSED_BYTES`] reached.
    Size,
    /// Over [`MAX_GZIP_RATIO`].
    Bomb,
    /// One token over [`MAX_TOKEN_BYTES`].
    Token,
    /// Not UTF-8, or a control character XML forbids.
    Encoding,
    /// The input ended inside a UTF-8 sequence: a cut, not a bad byte.
    CutCharacter,
}

/// What the guard and the parser share.
#[derive(Debug, Default)]
pub(super) struct Shared {
    /// Decompressed bytes handed to the XML reader.
    read: Cell<u64>,
    /// Bytes read from the source (compressed when gzip).
    compressed: Cell<u64>,
    /// Where the last event the reader returned ended: the parser sets it.
    event_end: Cell<u64>,
    stop: Cell<Option<Stop>>,
    /// The source itself failed (not the gzip decoder).
    source_failed: Cell<bool>,
    gzip: Cell<bool>,
    /// The guarded stream has ended.
    ended: Cell<bool>,
}

impl Shared {
    pub(super) fn set_event_end(&self, position: u64) {
        self.event_end.set(position);
    }

    pub(super) fn stop(&self) -> Option<Stop> {
        self.stop.get()
    }

    pub(super) fn source_failed(&self) -> bool {
        self.source_failed.get()
    }

    pub(super) fn is_gzip(&self) -> bool {
        self.gzip.get()
    }

    /// Whether the reader has seen every byte: the stream ended and nothing
    /// is left past `position`, the reader's.
    pub(super) fn consumed(&self, position: u64) -> bool {
        self.ended.get() && position >= self.read.get()
    }
}

/// `source` as the XML reader reads it: gunzipped when it starts with the
/// gzip magic bytes (concatenated members read as one stream, as the sync
/// database reader does), and guarded.
pub(super) fn open<'a>(mut source: impl Read + 'a) -> io::Result<(impl Read + 'a, Rc<Shared>)> {
    let shared = Rc::new(Shared::default());
    let mut magic = [0u8; 2];
    let mut have = 0;
    while have < magic.len() {
        match source.read(&mut magic[have..]) {
            Ok(0) => break,
            Ok(n) => have += n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
            Err(err) => return Err(err),
        }
    }
    shared.compressed.set(have as u64);
    let head = io::Cursor::new(magic).take(have as u64);
    let counted = Counted {
        inner: source,
        shared: Rc::clone(&shared),
    };
    let inner: Box<dyn Read + 'a> = if magic[..have] == [0x1f, 0x8b] {
        shared.gzip.set(true);
        Box::new(MultiGzDecoder::new(head.chain(counted)))
    } else {
        Box::new(head.chain(counted))
    };
    let guard = Guard {
        inner,
        shared: Rc::clone(&shared),
        carry: [0; 4],
        carry_len: 0,
    };
    Ok((guard, shared))
}

/// Counts the source's bytes, and marks its own failures.
struct Counted<R> {
    inner: R,
    shared: Rc<Shared>,
}

impl<R: Read> Read for Counted<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self.inner.read(buf) {
            Ok(n) => {
                let total = self.shared.compressed.get().saturating_add(n as u64);
                self.shared.compressed.set(total);
                Ok(n)
            }
            Err(err) => {
                if err.kind() != io::ErrorKind::Interrupted {
                    self.shared.source_failed.set(true);
                }
                Err(err)
            }
        }
    }
}

/// The decompressed stream, bounded and checked.
struct Guard<R> {
    inner: R,
    shared: Rc<Shared>,
    /// The start of a UTF-8 sequence the last read cut.
    carry: [u8; 4],
    carry_len: usize,
}

impl<R: Read> Guard<R> {
    fn stopped(&self, why: Stop) -> io::Result<usize> {
        self.shared.stop.set(Some(why));
        Err(io::Error::other("the catalog stream was stopped"))
    }

    /// Whether `bytes`, after what came before, are still UTF-8 with no
    /// control character XML forbids (tab, line feed and carriage return
    /// are the only ones it allows).
    fn check_text(&mut self, mut bytes: &[u8]) -> bool {
        if bytes
            .iter()
            .any(|&byte| byte < 0x20 && !matches!(byte, b'\t' | b'\n' | b'\r'))
        {
            return false;
        }
        if self.carry_len > 0 {
            let width = utf8_width(self.carry[0]);
            let take = (width - self.carry_len).min(bytes.len());
            self.carry[self.carry_len..self.carry_len + take].copy_from_slice(&bytes[..take]);
            self.carry_len += take;
            bytes = &bytes[take..];
            if self.carry_len < width {
                return true;
            }
            if std::str::from_utf8(&self.carry[..width]).is_err() {
                return false;
            }
            self.carry_len = 0;
        }
        match std::str::from_utf8(bytes) {
            Ok(_) => true,
            // A sequence cut at the end of this read: finished by the next.
            Err(err) if err.error_len().is_none() => {
                let tail = &bytes[err.valid_up_to()..];
                self.carry[..tail.len()].copy_from_slice(tail);
                self.carry_len = tail.len();
                true
            }
            Err(_) => false,
        }
    }
}

/// The length of the UTF-8 sequence `lead` starts (only called on the lead
/// byte of a valid but cut sequence).
fn utf8_width(lead: u8) -> usize {
    match lead {
        0xc0..=0xdf => 2,
        0xe0..=0xef => 3,
        _ => 4,
    }
}

impl<R: Read> Read for Guard<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if let Some(why) = self.shared.stop.get() {
            return self.stopped(why);
        }
        let read = self.shared.read.get();
        // The reader asks for more only once its buffer is used up, so this
        // much past the last event's end is one token over its bound.
        if read.saturating_sub(self.shared.event_end.get()) > MAX_TOKEN_BYTES + READ_BUFFER as u64 {
            return self.stopped(Stop::Token);
        }
        let n = if read >= MAX_DECOMPRESSED_BYTES {
            // Exactly at the cap is fine; one more byte is not.
            match self.inner.read(&mut [0u8; 1])? {
                0 => 0,
                _ => return self.stopped(Stop::Size),
            }
        } else {
            let room = usize::try_from(MAX_DECOMPRESSED_BYTES - read).unwrap_or(usize::MAX);
            let room = buf.len().min(room);
            self.inner.read(&mut buf[..room])?
        };
        if n == 0 {
            if self.carry_len > 0 {
                return self.stopped(Stop::CutCharacter);
            }
            self.shared.ended.set(true);
            return Ok(0);
        }
        let read = read + n as u64;
        self.shared.read.set(read);
        if self.shared.gzip.get()
            && read > GZIP_RATIO_FLOOR
            && read / MAX_GZIP_RATIO > self.shared.compressed.get()
        {
            return self.stopped(Stop::Bomb);
        }
        if !self.check_text(&buf[..n]) {
            return self.stopped(Stop::Encoding);
        }
        Ok(n)
    }
}
