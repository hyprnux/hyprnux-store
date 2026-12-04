//! The AUR's metadata archive, `packages-meta-ext-v1.json.gz`, read into
//! typed and bounded [`AurPackage`]s. Pure: bytes in, entries out, no
//! file, network or process.
//!
//! The archive is untrusted input, and not signed by the AUR: it is a
//! search index, never a trust source, and nothing is installed from it.
//!
//! **Bounds.** The gzip body is at most [`MAX_COMPRESSED_BYTES`] (the
//! fetch's own cap, and the cache's), and the reader stops past
//! [`MAX_DECOMPRESSED_BYTES`] of JSON, whatever the gzip header claims: an
//! archive that inflates past it is refused whole ([`ArchiveError::TooLarge`]).
//! At most [`MAX_ENTRIES`] packages are kept; the ones past it are skipped
//! unread and counted. serde_json's own nesting limit (128) bounds the depth.
//!
//! **Typed, never a tree.** The array is streamed one entry at a time with
//! serde visitors: each known field is read into its own type and checked
//! against its cap, every other field is skipped by `IgnoredAny` (nothing
//! of it is kept), and no `serde_json::Value` is ever built. An entry with
//! a field of the wrong type or past its cap, a name that is not a package
//! name, a missing required field, a field given twice, or an element that
//! is not an object is dropped and counted ([`Archive::dropped`]); it never
//! stops the read. Broken JSON does: the archive is refused.
//!
//! **Plain text.** Text is shown, never interpreted: the description and the
//! maintainer lose their control and format characters (the bidi controls
//! among them, as the editorial taglines are held to), and the upstream link
//! is kept only when it is an `http`/`https` URL of plain ASCII. No field is
//! ever handed to a command.

use std::fmt;
use std::io::{self, BufReader, Read};

use flate2::read::GzDecoder;
use serde::de::{self, DeserializeSeed, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};

use crate::catalog::editorial::plain_char;
use crate::ident::PackageName;

const MIB: u64 = 1024 * 1024;

/// The largest archive read: the fetch's cap for its download.
pub const MAX_COMPRESSED_BYTES: u64 = 32 * MIB;
/// The most JSON read out of it (the real one is about 10 times its gzip).
pub const MAX_DECOMPRESSED_BYTES: u64 = 256 * MIB;
/// The most packages kept (the AUR lists about 100,000).
pub const MAX_ENTRIES: usize = 200_000;
/// A version, as pacman writes it (`1:2.3.4-1`).
pub const MAX_VERSION_BYTES: usize = 128;
pub const MAX_DESCRIPTION_BYTES: usize = 2048;
pub const MAX_URL_BYTES: usize = 1024;
pub const MAX_MAINTAINER_BYTES: usize = 128;
/// The most licenses or keywords of one package, and the longest one.
pub const MAX_LIST_LEN: usize = 32;
pub const MAX_LIST_ITEM_BYTES: usize = 128;
/// The latest date taken (2100-01-01), so a date always formats.
pub const MAX_TIMESTAMP: u64 = 4_102_444_800;
/// The highest popularity taken: the AUR's is a decaying vote sum, far below.
pub const MAX_POPULARITY: f64 = 1_000_000.0;

/// One package of the archive, every field checked.
#[derive(Debug, Clone, PartialEq)]
pub struct AurPackage {
    pub name: PackageName,
    /// Its `PackageBase`: the build that makes it.
    pub base: PackageName,
    pub version: String,
    pub description: Option<String>,
    /// `URL`, the upstream project, only an `http`/`https` URL.
    pub upstream: Option<String>,
    pub votes: u64,
    pub popularity: f64,
    /// When it was flagged out of date, seconds since the epoch.
    pub out_of_date: Option<u64>,
    /// `None`: no maintainer (orphaned).
    pub maintainer: Option<String>,
    pub first_submitted: u64,
    pub last_modified: u64,
    pub licenses: Vec<String>,
    pub keywords: Vec<String>,
}

/// What a read kept and left.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Archive {
    pub packages: Vec<AurPackage>,
    /// Entries dropped: malformed or out of bounds.
    pub dropped: usize,
    /// Entries past [`MAX_ENTRIES`], skipped unread.
    pub over_cap: usize,
}

/// Why an archive was refused whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchiveError {
    /// More than [`MAX_COMPRESSED_BYTES`] of gzip.
    CompressedTooLarge,
    /// More than [`MAX_DECOMPRESSED_BYTES`] of JSON.
    TooLarge,
    /// Not gzip, or a broken stream.
    Gzip,
    /// Not a JSON array, or broken JSON.
    Json,
}

impl ArchiveError {
    /// A fixed word, for the update check's report.
    pub fn word(self) -> &'static str {
        match self {
            Self::CompressedTooLarge => "compressed-too-large",
            Self::TooLarge => "too-large",
            Self::Gzip => "gzip",
            Self::Json => "json",
        }
    }
}

/// Reads the gzip'd archive `gz` (see the module docs).
pub fn read(gz: &[u8]) -> Result<Archive, ArchiveError> {
    read_bounded(gz, MAX_DECOMPRESSED_BYTES)
}

/// [`read`] with another bound on the JSON: tests prove the bound with a
/// small one.
pub(crate) fn read_bounded(gz: &[u8], max_json: u64) -> Result<Archive, ArchiveError> {
    read_with(gz, max_json, MAX_ENTRIES)
}

/// [`read_bounded`] keeping at most `max_entries` packages.
fn read_with(gz: &[u8], max_json: u64, max_entries: usize) -> Result<Archive, ArchiveError> {
    if gz.len() as u64 > MAX_COMPRESSED_BYTES {
        return Err(ArchiveError::CompressedTooLarge);
    }
    let mut input = BufReader::with_capacity(
        64 * 1024,
        Capped {
            inner: GzDecoder::new(gz),
            left: max_json,
            over: false,
        },
    );
    let mut archive = Archive::default();
    let parsed = {
        let mut json = serde_json::Deserializer::from_reader(&mut input);
        json.deserialize_seq(ArchiveVisitor {
            out: &mut archive,
            cap: max_entries,
        })
        .and_then(|()| json.end())
    };
    match parsed {
        Ok(()) => Ok(archive),
        Err(_) if input.get_ref().over => Err(ArchiveError::TooLarge),
        Err(why) if why.is_io() => Err(ArchiveError::Gzip),
        Err(_) => Err(ArchiveError::Json),
    }
}

/// A reader that gives at most `left` bytes, then fails and says so.
struct Capped<R> {
    inner: R,
    left: u64,
    over: bool,
}

impl<R: Read> Read for Capped<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.left == 0 {
            // One byte more than the bound means it is past it.
            let mut probe = [0u8; 1];
            return match self.inner.read(&mut probe)? {
                0 => Ok(0),
                _ => {
                    self.over = true;
                    Err(io::Error::other("past the bound"))
                }
            };
        }
        let want = buf
            .len()
            .min(usize::try_from(self.left).unwrap_or(usize::MAX));
        let read = self.inner.read(&mut buf[..want])?;
        self.left -= read as u64;
        Ok(read)
    }
}

struct ArchiveVisitor<'a> {
    out: &'a mut Archive,
    /// The most packages kept: [`MAX_ENTRIES`].
    cap: usize,
}

impl<'de> Visitor<'de> for ArchiveVisitor<'_> {
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("an array of packages")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
        loop {
            if self.out.packages.len() >= self.cap {
                match seq.next_element::<IgnoredAny>()? {
                    Some(_) => self.out.over_cap += 1,
                    None => return Ok(()),
                }
                continue;
            }
            match seq.next_element::<Element>()? {
                Some(Element(Some(package))) => self.out.packages.push(package),
                Some(Element(None)) => self.out.dropped += 1,
                None => return Ok(()),
            }
        }
    }
}

/// One element of the array: a package, or `None` when it was dropped.
struct Element(Option<AurPackage>);

impl<'de> de::Deserialize<'de> for Element {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(ElementVisitor)
    }
}

/// The fields read; any other is skipped.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Field {
    Name,
    PackageBase,
    Version,
    Description,
    Url,
    NumVotes,
    Popularity,
    OutOfDate,
    Maintainer,
    FirstSubmitted,
    LastModified,
    License,
    Keywords,
    Other,
}

impl Field {
    fn bit(self) -> u16 {
        1 << (self as u16)
    }
}

impl<'de> de::Deserialize<'de> for Field {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct FieldVisitor;
        impl Visitor<'_> for FieldVisitor {
            type Value = Field;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a field name")
            }
            fn visit_str<E: de::Error>(self, name: &str) -> Result<Field, E> {
                Ok(match name {
                    "Name" => Field::Name,
                    "PackageBase" => Field::PackageBase,
                    "Version" => Field::Version,
                    "Description" => Field::Description,
                    "URL" => Field::Url,
                    "NumVotes" => Field::NumVotes,
                    "Popularity" => Field::Popularity,
                    "OutOfDate" => Field::OutOfDate,
                    "Maintainer" => Field::Maintainer,
                    "FirstSubmitted" => Field::FirstSubmitted,
                    "LastModified" => Field::LastModified,
                    "License" => Field::License,
                    "Keywords" => Field::Keywords,
                    _ => Field::Other,
                })
            }
        }
        deserializer.deserialize_identifier(FieldVisitor)
    }
}

/// What one entry's fields gave, before the entry is checked whole.
#[derive(Default)]
struct Raw {
    name: Option<String>,
    base: Option<String>,
    version: Option<String>,
    description: Option<String>,
    url: Option<String>,
    votes: Option<u64>,
    popularity: Option<f64>,
    out_of_date: Option<u64>,
    maintainer: Option<String>,
    first_submitted: Option<u64>,
    last_modified: Option<u64>,
    licenses: Vec<String>,
    keywords: Vec<String>,
}

struct ElementVisitor;

impl<'de> Visitor<'de> for ElementVisitor {
    type Value = Element;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a package object")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Element, A::Error> {
        let mut raw = Raw::default();
        let mut seen = 0u16;
        let mut bad = false;
        while let Some(field) = map.next_key::<Field>()? {
            if field != Field::Other {
                bad |= seen & field.bit() != 0;
                seen |= field.bit();
            }
            // Each value is read in full, kept or not, so the stream stays
            // in step whatever the entry holds.
            let ok = match field {
                Field::Name => text(&mut map, crate::ident::PACKAGE_NAME_MAX, &mut raw.name)?,
                Field::PackageBase => {
                    text(&mut map, crate::ident::PACKAGE_NAME_MAX, &mut raw.base)?
                }
                Field::Version => text(&mut map, MAX_VERSION_BYTES, &mut raw.version)?,
                Field::Description => text(&mut map, MAX_DESCRIPTION_BYTES, &mut raw.description)?,
                Field::Url => text(&mut map, MAX_URL_BYTES, &mut raw.url)?,
                Field::Maintainer => text(&mut map, MAX_MAINTAINER_BYTES, &mut raw.maintainer)?,
                Field::NumVotes => number(&mut map, &mut raw.votes)?,
                Field::OutOfDate => number(&mut map, &mut raw.out_of_date)?,
                Field::FirstSubmitted => number(&mut map, &mut raw.first_submitted)?,
                Field::LastModified => number(&mut map, &mut raw.last_modified)?,
                Field::Popularity => {
                    let value = map.next_value::<Scalar>()?;
                    match value {
                        Scalar::Number(value) => {
                            raw.popularity = Some(value);
                            true
                        }
                        Scalar::Null => true,
                        _ => false,
                    }
                }
                Field::License => list(&mut map, &mut raw.licenses)?,
                Field::Keywords => list(&mut map, &mut raw.keywords)?,
                Field::Other => {
                    map.next_value::<IgnoredAny>()?;
                    true
                }
            };
            bad |= !ok;
        }
        Ok(Element(if bad { None } else { package(raw) }))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Element, A::Error> {
        while seq.next_element::<IgnoredAny>()?.is_some() {}
        Ok(Element(None))
    }

    fn visit_bool<E: de::Error>(self, _: bool) -> Result<Element, E> {
        Ok(Element(None))
    }

    fn visit_i64<E: de::Error>(self, _: i64) -> Result<Element, E> {
        Ok(Element(None))
    }

    fn visit_u64<E: de::Error>(self, _: u64) -> Result<Element, E> {
        Ok(Element(None))
    }

    fn visit_f64<E: de::Error>(self, _: f64) -> Result<Element, E> {
        Ok(Element(None))
    }

    fn visit_str<E: de::Error>(self, _: &str) -> Result<Element, E> {
        Ok(Element(None))
    }

    fn visit_unit<E: de::Error>(self) -> Result<Element, E> {
        Ok(Element(None))
    }
}

/// The most bytes of an RPC `info` answer read: a few names' entries, far
/// below the request's own cap.
pub const MAX_INFO_BYTES: usize = 256 * 1024;
/// The most results an `info` answer may hold: one per name asked, and
/// the store asks one at a time.
#[cfg_attr(not(feature = "net"), allow(dead_code))] // the prepare's check of the moment, a `net` build's
pub const MAX_INFO_RESULTS: usize = 16;

/// Why an RPC `info` answer was refused whole.
#[cfg_attr(not(feature = "net"), allow(dead_code))] // the prepare's check of the moment, a `net` build's
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum InfoError {
    #[error("the answer is larger than {MAX_INFO_BYTES} bytes")]
    TooLarge,
    /// Not the answer's JSON, or more than [`MAX_INFO_RESULTS`] results.
    #[error("the answer is not readable")]
    Json,
    /// The AUR answered an error, or another kind than `multiinfo`.
    #[error("the AUR answered an error")]
    Refused,
}

/// The AUR's RPC `info` answer (`{"type":"multiinfo","results":[…]}`, the
/// other fields skipped): each result read with the archive's own entry
/// rules (the same fields, the same caps), a result out of them dropped.
/// Pure: bytes in, entries out. Anything but a `multiinfo` answer within
/// [`MAX_INFO_BYTES`] and [`MAX_INFO_RESULTS`] is refused.
#[cfg_attr(not(feature = "net"), allow(dead_code))] // the prepare's check of the moment, a `net` build's
pub fn read_info(json: &[u8]) -> Result<Vec<AurPackage>, InfoError> {
    if json.len() > MAX_INFO_BYTES {
        return Err(InfoError::TooLarge);
    }
    let answer: InfoAnswer = serde_json::from_slice(json).map_err(|_| InfoError::Json)?;
    if answer.kind != "multiinfo" {
        return Err(InfoError::Refused);
    }
    Ok(answer.results.0)
}

#[cfg_attr(not(feature = "net"), allow(dead_code))] // the prepare's check of the moment, a `net` build's
#[derive(serde::Deserialize)]
struct InfoAnswer {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    results: InfoResults,
}

/// The results, each through [`Element`], at most [`MAX_INFO_RESULTS`].
#[cfg_attr(not(feature = "net"), allow(dead_code))] // the prepare's check of the moment, a `net` build's
#[derive(Default)]
struct InfoResults(Vec<AurPackage>);

impl<'de> de::Deserialize<'de> for InfoResults {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ResultsVisitor;
        impl<'de> Visitor<'de> for ResultsVisitor {
            type Value = InfoResults;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an array of packages")
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<InfoResults, A::Error> {
                let mut kept = Vec::new();
                let mut seen = 0usize;
                while let Some(Element(package)) = seq.next_element::<Element>()? {
                    seen += 1;
                    if seen > MAX_INFO_RESULTS {
                        return Err(de::Error::custom("too many results"));
                    }
                    kept.extend(package);
                }
                Ok(InfoResults(kept))
            }
        }
        deserializer.deserialize_seq(ResultsVisitor)
    }
}

/// A text field into `slot`: `false` when it is not a string (or `null`)
/// within `max` bytes.
fn text<'de, A: MapAccess<'de>>(
    map: &mut A,
    max: usize,
    slot: &mut Option<String>,
) -> Result<bool, A::Error> {
    Ok(match map.next_value_seed(ScalarSeed { max })? {
        Scalar::Text(value) => {
            *slot = Some(value);
            true
        }
        Scalar::Null => true,
        _ => false,
    })
}

/// A whole number field into `slot`: `false` when it is not one (or
/// `null`) within [`MAX_TIMESTAMP`]-sized bounds.
fn number<'de, A: MapAccess<'de>>(map: &mut A, slot: &mut Option<u64>) -> Result<bool, A::Error> {
    Ok(match map.next_value::<Scalar>()? {
        Scalar::Number(value)
            if value >= 0.0 && value.fract() == 0.0 && value <= MAX_TIMESTAMP as f64 =>
        {
            *slot = Some(value as u64);
            true
        }
        Scalar::Null => true,
        _ => false,
    })
}

/// A list of short strings into `slot`: `false` past [`MAX_LIST_LEN`]
/// items, an item past [`MAX_LIST_ITEM_BYTES`], or anything else than
/// strings (or `null`).
fn list<'de, A: MapAccess<'de>>(map: &mut A, slot: &mut Vec<String>) -> Result<bool, A::Error> {
    match map.next_value::<List>()? {
        List(Some(items)) => {
            *slot = items;
            Ok(true)
        }
        List(None) => Ok(false),
    }
}

/// One JSON value, as far as a field needs it: text is kept only within
/// its bound, any container is skipped unread.
enum Scalar {
    Null,
    Number(f64),
    Text(String),
    /// Text past its bound, or a value of another type.
    Other,
}

impl<'de> de::Deserialize<'de> for Scalar {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        ScalarSeed { max: 0 }.deserialize(deserializer)
    }
}

/// Reads a [`Scalar`] whose text may be `max` bytes at most.
struct ScalarSeed {
    max: usize,
}

impl<'de> DeserializeSeed<'de> for ScalarSeed {
    type Value = Scalar;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Scalar, D::Error> {
        deserializer.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for ScalarSeed {
    type Value = Scalar;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a value")
    }

    fn visit_unit<E: de::Error>(self) -> Result<Scalar, E> {
        Ok(Scalar::Null)
    }

    fn visit_none<E: de::Error>(self) -> Result<Scalar, E> {
        Ok(Scalar::Null)
    }

    fn visit_bool<E: de::Error>(self, _: bool) -> Result<Scalar, E> {
        Ok(Scalar::Other)
    }

    fn visit_u64<E: de::Error>(self, value: u64) -> Result<Scalar, E> {
        Ok(Scalar::Number(value as f64))
    }

    fn visit_i64<E: de::Error>(self, value: i64) -> Result<Scalar, E> {
        Ok(Scalar::Number(value as f64))
    }

    fn visit_f64<E: de::Error>(self, value: f64) -> Result<Scalar, E> {
        Ok(Scalar::Number(value))
    }

    fn visit_str<E: de::Error>(self, value: &str) -> Result<Scalar, E> {
        Ok(if value.len() <= self.max {
            Scalar::Text(value.to_owned())
        } else {
            Scalar::Other
        })
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Scalar, A::Error> {
        while seq.next_element::<IgnoredAny>()?.is_some() {}
        Ok(Scalar::Other)
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Scalar, A::Error> {
        while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
        Ok(Scalar::Other)
    }
}

/// A list field: `Some` items when it is `null` (none) or an array of at
/// most [`MAX_LIST_LEN`] strings of at most [`MAX_LIST_ITEM_BYTES`];
/// `None` otherwise, the rest read unkept.
struct List(Option<Vec<String>>);

impl<'de> de::Deserialize<'de> for List {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ListVisitor;
        impl<'de> Visitor<'de> for ListVisitor {
            type Value = List;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a list of names")
            }
            fn visit_unit<E: de::Error>(self) -> Result<List, E> {
                Ok(List(Some(Vec::new())))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<List, A::Error> {
                let mut items = Vec::new();
                let mut ok = true;
                while let Some(item) = seq.next_element_seed(ScalarSeed {
                    max: MAX_LIST_ITEM_BYTES,
                })? {
                    match item {
                        Scalar::Text(text) if ok && items.len() < MAX_LIST_LEN => items.push(text),
                        _ => ok = false,
                    }
                }
                Ok(List(ok.then_some(items)))
            }
            fn visit_bool<E: de::Error>(self, _: bool) -> Result<List, E> {
                Ok(List(None))
            }
            fn visit_u64<E: de::Error>(self, _: u64) -> Result<List, E> {
                Ok(List(None))
            }
            fn visit_i64<E: de::Error>(self, _: i64) -> Result<List, E> {
                Ok(List(None))
            }
            fn visit_f64<E: de::Error>(self, _: f64) -> Result<List, E> {
                Ok(List(None))
            }
            fn visit_str<E: de::Error>(self, _: &str) -> Result<List, E> {
                Ok(List(None))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<List, A::Error> {
                while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                Ok(List(None))
            }
        }
        deserializer.deserialize_any(ListVisitor)
    }
}

/// The checked package of `raw`, or `None` when a required field is
/// missing or out of its rules.
fn package(raw: Raw) -> Option<AurPackage> {
    let name: PackageName = raw.name?.parse().ok()?;
    let base: PackageName = raw.base?.parse().ok()?;
    let version = raw.version.filter(|version| plain_version(version))?;
    let popularity = raw
        .popularity
        .filter(|value| value.is_finite() && (0.0..=MAX_POPULARITY).contains(value))?;
    let lists_plain = raw
        .licenses
        .iter()
        .chain(&raw.keywords)
        .all(|item| item.chars().all(plain_char));
    if !lists_plain {
        return None;
    }
    Some(AurPackage {
        name,
        base,
        version,
        description: raw
            .description
            .map(|text| clean(&text))
            .filter(|text| !text.is_empty()),
        upstream: raw.url.filter(|url| web_url(url)),
        votes: raw.votes?,
        popularity,
        out_of_date: raw.out_of_date,
        maintainer: raw
            .maintainer
            .map(|text| clean(&text))
            .filter(|text| !text.is_empty()),
        first_submitted: raw.first_submitted?,
        last_modified: raw.last_modified?,
        licenses: raw.licenses,
        keywords: raw.keywords,
    })
}

/// A version as pacman writes one: printable ASCII with no space.
fn plain_version(version: &str) -> bool {
    !version.is_empty() && version.bytes().all(|byte| byte.is_ascii_graphic())
}

/// `text` as one line of plain text: what is not a plain character (a
/// control, a separator, a format character but ZWNJ and ZWJ) becomes a
/// space, runs of spaces one, the ends trimmed.
fn clean(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        let c = if plain_char(c) { c } else { ' ' };
        if c == ' ' && (out.is_empty() || out.ends_with(' ')) {
            continue;
        }
        out.push(c);
    }
    let trimmed = out.trim_end().len();
    out.truncate(trimmed);
    out
}

/// An `http`/`https` URL of plain ASCII, with a host: shown as text only.
fn web_url(url: &str) -> bool {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"));
    rest.is_some_and(|rest| {
        !rest.is_empty()
            && !rest.starts_with('/')
            && url.bytes().all(|byte| byte.is_ascii_graphic())
    })
}

#[cfg(test)]
mod tests;
