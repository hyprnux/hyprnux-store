//! Conditional GETs: the validators a response carries and the next request
//! sends back, each a bounded newtype. A value that does not parse is no
//! validator (the next request is then unconditional), never an error.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// The longest entity-tag kept.
pub const ETAG_MAX: usize = 256;
/// The longest HTTP-date read (the longest form is about 40 bytes).
const DATE_MAX: usize = 64;
/// The longest media type kept.
pub const MEDIA_TYPE_MAX: usize = 64;

/// An RFC 9110 entity-tag: an optional `W/`, then a quoted string of
/// visible ASCII other than `"`; at most [`ETAG_MAX`] bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntityTag(String);

impl EntityTag {
    pub fn parse(text: &str) -> Option<Self> {
        if text.len() > ETAG_MAX {
            return None;
        }
        let quoted = text.strip_prefix("W/").unwrap_or(text);
        let inner = quoted.strip_prefix('"')?.strip_suffix('"')?;
        if !inner
            .bytes()
            .all(|byte| byte == 0x21 || (0x23..=0x7e).contains(&byte))
        {
            return None;
        }
        Some(Self(text.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// An HTTP-date, to the second: IMF-fixdate and the two obsolete forms a
/// recipient must accept (RFC 850, asctime) are read; IMF-fixdate is
/// written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct HttpDate(SystemTime);

impl HttpDate {
    pub fn parse(text: &str) -> Option<Self> {
        if text.len() > DATE_MAX {
            return None;
        }
        httpdate::parse_http_date(text).ok().map(Self)
    }

    /// `time` cut to the second. Before 1970 it is no date.
    pub fn from_system_time(time: SystemTime) -> Option<Self> {
        let seconds = time.duration_since(UNIX_EPOCH).ok()?.as_secs();
        Some(Self(UNIX_EPOCH + Duration::from_secs(seconds)))
    }

    pub fn to_system_time(self) -> SystemTime {
        self.0
    }

    pub fn to_header(self) -> String {
        httpdate::fmt_http_date(self.0)
    }
}

/// What a response said about its version, and what a request sends back.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Validators {
    pub etag: Option<EntityTag>,
    pub last_modified: Option<HttpDate>,
}

impl Validators {
    pub fn none() -> Self {
        Self::default()
    }

    pub fn is_empty(&self) -> bool {
        self.etag.is_none() && self.last_modified.is_none()
    }

    /// From a response's `ETag` and `Last-Modified` header values.
    pub fn from_headers(etag: Option<&str>, last_modified: Option<&str>) -> Self {
        Self {
            etag: etag.and_then(EntityTag::parse),
            last_modified: last_modified.and_then(HttpDate::parse),
        }
    }
}

/// A `Content-Type`'s `type/subtype`, lower-case, parameters dropped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaType(String);

fn is_token(text: &str) -> bool {
    !text.is_empty()
        && text.bytes().all(|byte| {
            byte.is_ascii_alphanumeric()
                || matches!(
                    byte,
                    b'!' | b'#'
                        | b'$'
                        | b'%'
                        | b'&'
                        | b'\''
                        | b'*'
                        | b'+'
                        | b'-'
                        | b'.'
                        | b'^'
                        | b'_'
                        | b'`'
                        | b'|'
                        | b'~'
                )
        })
}

impl MediaType {
    pub fn parse(text: &str) -> Option<Self> {
        let essence = text.split(';').next()?.trim().to_ascii_lowercase();
        if essence.len() > MEDIA_TYPE_MAX {
            return None;
        }
        let (kind, subtype) = essence.split_once('/')?;
        (is_token(kind) && is_token(subtype)).then_some(Self(essence))
    }
}

/// How a mirror's answer compares with the copy the store holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Freshness {
    /// Newer than the copy, or nothing to compare: replace the copy and
    /// give it the answer's `Last-Modified` as its mtime.
    Replace,
    /// Older than the copy (a mirror behind the one used before): the copy
    /// is kept.
    KeepCopy,
}

/// The mirror rule: a database answer older than the copy is ignored.
pub fn freshness(copy: Option<HttpDate>, answer: Option<HttpDate>) -> Freshness {
    match (copy, answer) {
        (Some(copy), Some(answer)) if answer < copy => Freshness::KeepCopy,
        _ => Freshness::Replace,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entity_tags_strong_weak_and_garbage() {
        let strong = EntityTag::parse("\"6704f0a1\"").unwrap();
        assert_eq!(strong.as_str(), "\"6704f0a1\"");
        assert!(EntityTag::parse("W/\"abc\"").is_some());
        assert!(EntityTag::parse("\"\"").is_some());
        for garbage in [
            "abc",
            "\"abc",
            "abc\"",
            "w/\"abc\"",
            "\"a\"b\"",
            "\"a b\"",
            "\"é\"",
            "\"a\u{7f}\"",
            "",
        ] {
            assert_eq!(EntityTag::parse(garbage), None, "{garbage:?}");
        }
        let long = format!("\"{}\"", "a".repeat(ETAG_MAX));
        assert_eq!(EntityTag::parse(&long), None);
        let longest = format!("\"{}\"", "a".repeat(ETAG_MAX - 2));
        assert!(EntityTag::parse(&longest).is_some());
    }

    #[test]
    fn http_dates_in_their_three_forms() {
        let expected = HttpDate::parse("Sun, 06 Nov 1994 08:49:37 GMT").unwrap();
        assert_eq!(
            HttpDate::parse("Sunday, 06-Nov-94 08:49:37 GMT"),
            Some(expected)
        );
        assert_eq!(HttpDate::parse("Sun Nov  6 08:49:37 1994"), Some(expected));
        assert_eq!(expected.to_header(), "Sun, 06 Nov 1994 08:49:37 GMT");
        assert_eq!(
            expected.to_system_time(),
            UNIX_EPOCH + Duration::from_secs(784_111_777)
        );
        for garbage in [
            "",
            "yesterday",
            "Sun, 06 Nov 1994 08:49:37",
            "Sun, 32 Nov 1994 08:49:37 GMT",
        ] {
            assert_eq!(HttpDate::parse(garbage), None, "{garbage:?}");
        }
        assert_eq!(HttpDate::parse(&"x".repeat(DATE_MAX + 1)), None);
        // To the second.
        let time = UNIX_EPOCH + Duration::from_millis(784_111_777_900);
        assert_eq!(HttpDate::from_system_time(time), Some(expected));
    }

    #[test]
    fn validators_from_headers_drop_what_does_not_parse() {
        let both = Validators::from_headers(Some("\"x\""), Some("Thu, 01 Oct 2026 12:00:00 GMT"));
        assert!(both.etag.is_some() && both.last_modified.is_some());
        let none = Validators::from_headers(Some("x"), Some("soon"));
        assert!(none.is_empty());
    }

    #[test]
    fn media_types_keep_their_essence() {
        assert_eq!(
            MediaType::parse("application/RSS+XML; charset=utf-8"),
            Some(MediaType("application/rss+xml".to_string()))
        );
        for garbage in ["text", "/plain", "text/", "te xt/plain", "text/pl\"ain"] {
            assert_eq!(MediaType::parse(garbage), None, "{garbage:?}");
        }
        let long = format!("image/{}", "x".repeat(MEDIA_TYPE_MAX));
        assert_eq!(MediaType::parse(&long), None);
    }

    #[test]
    fn an_older_mirror_answer_keeps_the_copy() {
        let older = HttpDate::parse("Wed, 30 Sep 2026 12:00:00 GMT");
        let newer = HttpDate::parse("Thu, 01 Oct 2026 12:00:00 GMT");
        assert_eq!(freshness(newer, older), Freshness::KeepCopy);
        assert_eq!(freshness(older, newer), Freshness::Replace);
        assert_eq!(freshness(newer, newer), Freshness::Replace);
        assert_eq!(freshness(None, older), Freshness::Replace);
        assert_eq!(freshness(newer, None), Freshness::Replace);
    }
}
