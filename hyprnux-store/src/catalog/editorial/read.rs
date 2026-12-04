//! The trusted open of the file and its bounded parse, all or nothing (see
//! the module docs of [`super`]).

use std::collections::HashSet;
use std::fmt;
use std::fs::File;
use std::io::Read as _;
use std::path::Path;

use hyprnux_policy::owned_and_not_writable;
use rustix::fs::{FileType, Mode, OFlags};
use rustix::io::Errno;
use serde::de::{self, Deserializer, MapAccess};
use serde::Deserialize;
use unicode_properties::{GeneralCategory, UnicodeGeneralCategory};

use super::{
    Collection, Editorial, Entry, EntryKind, Refused, Source, ADDED_YEARS, COLLECTIONS_MAX,
    COLLECTION_APPS_MAX, COLLECTION_ID_MAX, DEPTH_MAX, ENTRIES_MAX, FEATURED_MAX, FILE_MAX,
    FILE_NAME, SHELF_MAX, SOURCES_MAX, TAGLINE_BYTES_MAX, TAGLINE_CHARS_MAX, TAGLINE_LANGS_MAX,
    VERSION,
};
use crate::backend::stamp::FileStamp;
use crate::calendar::{civil_from_days, days_from_civil};
use crate::catalog::{Lang, Localized};
use crate::helper::root::{DirRefused, HelperRoot};
use crate::ident::{AppId, PackageName, RepoName};

/// A link on the way, not a regular file (a FIFO, a device, a folder), not
/// the owner's, writable by its group or others, or no trust to read under.
const UNTRUSTED: &str = "untrusted";
const UNREADABLE: &str = "unreadable";
const TOO_LARGE: &str = "too-large";

/// How the file is opened: never through a link, never blocking on a FIFO,
/// never a controlling terminal, never inherited by a child.
const FILE_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::NOFOLLOW)
    .union(OFlags::NONBLOCK)
    .union(OFlags::NOCTTY)
    .union(OFlags::CLOEXEC);

/// Opens [`FILE_NAME`] in `dir` (as it is on the system) under `trust`:
/// every folder by [`HelperRoot::open_dir`], then the file from the last
/// one's descriptor, checked on its own `fstat`. `Ok(None)`: no folder or no
/// file.
pub(super) fn open(
    trust: Option<HelperRoot>,
    dir: &Path,
) -> Result<Option<(File, FileStamp)>, &'static str> {
    let trust = trust.ok_or(UNTRUSTED)?;
    let folder = match trust.open_dir(dir) {
        Ok(folder) => folder,
        Err(DirRefused::Missing(_)) => return Ok(None),
        Err(DirRefused::Io(..)) => return Err(UNREADABLE),
        Err(_) => return Err(UNTRUSTED),
    };
    let fd = match rustix::fs::openat(&folder, FILE_NAME, FILE_FLAGS, Mode::empty()) {
        Ok(fd) => fd,
        Err(Errno::NOENT) => return Ok(None),
        Err(Errno::LOOP) => return Err(UNTRUSTED),
        Err(_) => return Err(UNREADABLE),
    };
    let stat = rustix::fs::fstat(&fd).map_err(|_| UNREADABLE)?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile
        || owned_and_not_writable(&stat, trust.owner()).is_err()
    {
        return Err(UNTRUSTED);
    }
    if stat.st_size < 0 || stat.st_size as u64 > FILE_MAX {
        return Err(TOO_LARGE);
    }
    let stamp = FileStamp::of(&fd).map_err(|_| UNREADABLE)?;
    Ok(Some((File::from(fd), stamp)))
}

/// The whole file, at most [`FILE_MAX`] bytes: one byte past the bound is
/// read, so a file that grew since its `fstat` is refused too.
pub(super) fn bytes(file: File) -> Result<Vec<u8>, &'static str> {
    let mut bytes = Vec::new();
    file.take(FILE_MAX + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| UNREADABLE)?;
    if bytes.len() as u64 > FILE_MAX {
        return Err(TOO_LARGE);
    }
    Ok(bytes)
}

/// The file's `version` alone: a newer schema says so before its unknown
/// fields refuse it.
#[derive(Deserialize)]
struct Head {
    version: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FileDe {
    #[allow(dead_code)] // checked by `Head`
    version: u64,
    entries: Vec<EntryDe>,
    #[serde(default)]
    collections: Vec<CollectionDe>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CollectionDe {
    id: String,
    title: TaglineDe,
    apps: Vec<AppId>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EntryDe {
    id: AppId,
    kind: EntryKind,
    sources: Vec<SourceDe>,
    #[serde(default)]
    tagline: Option<TaglineDe>,
    #[serde(default)]
    added: Option<String>,
}

/// Externally tagged: any other tag (`flatpak`, `snap`) is an unknown
/// variant, and refuses the file.
#[derive(Deserialize)]
enum SourceDe {
    #[serde(rename = "pacman")]
    Pacman(PacmanDe),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PacmanDe {
    repo: RepoName,
    package: PackageName,
}

/// A tagline as written: language to text, each key once (compared after
/// unescaping), at most [`TAGLINE_LANGS_MAX`]. Checked by [`tagline`].
struct TaglineDe(Vec<(String, String)>);

impl<'de> Deserialize<'de> for TaglineDe {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> de::Visitor<'de> for Visitor {
            type Value = TaglineDe;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a map from language to text")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<TaglineDe, A::Error> {
                let mut pairs: Vec<(String, String)> = Vec::new();
                while let Some(lang) = map.next_key::<String>()? {
                    if pairs.iter().any(|(known, _)| *known == lang) {
                        return Err(de::Error::custom("a language given twice"));
                    }
                    if pairs.len() == TAGLINE_LANGS_MAX {
                        return Err(de::Error::custom("too many languages"));
                    }
                    pairs.push((lang, map.next_value()?));
                }
                Ok(TaglineDe(pairs))
            }
        }
        deserializer.deserialize_map(Visitor)
    }
}

/// The file's bytes, checked whole: UTF-8 with no BOM, nested at most
/// [`DEPTH_MAX`] deep (before any parser runs), version [`VERSION`], the
/// schema with no unknown field and no key twice, then every bound.
pub(super) fn parse(bytes: &[u8]) -> Result<Editorial, Refused> {
    let fault = Refused::Fault;
    if bytes.starts_with(b"\xEF\xBB\xBF") {
        return Err(fault("bom"));
    }
    if std::str::from_utf8(bytes).is_err() {
        return Err(fault("not-utf8"));
    }
    if !nests_within(bytes, DEPTH_MAX) {
        return Err(fault("too-deep"));
    }
    let head: Head = serde_json::from_slice(bytes).map_err(json_fault)?;
    if head.version != VERSION {
        return Err(Refused::Version(head.version));
    }
    let file: FileDe = serde_json::from_slice(bytes).map_err(json_fault)?;
    check(file).map_err(fault)
}

fn json_fault(error: serde_json::Error) -> Refused {
    use serde_json::error::Category;
    Refused::Fault(match error.classify() {
        Category::Syntax | Category::Eof => "syntax",
        Category::Data => "schema",
        Category::Io => UNREADABLE,
    })
}

/// Whether objects and arrays nest at most `max` deep, the file itself
/// being 1, counted on the bytes outside strings (an escaped quote stays in
/// its string): a deep file costs no stack. Anything that is not JSON is
/// the parser's to refuse.
fn nests_within(bytes: &[u8], max: usize) -> bool {
    let (mut depth, mut in_string, mut escaped) = (0usize, false, false);
    for &byte in bytes {
        if in_string {
            match byte {
                _ if escaped => escaped = false,
                b'\\' => escaped = true,
                b'"' => in_string = false,
                _ => {}
            }
            continue;
        }
        match byte {
            b'"' => in_string = true,
            b'{' | b'[' => {
                depth += 1;
                if depth > max {
                    return false;
                }
            }
            b'}' | b']' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    true
}

/// The bounds and rules serde does not hold, on the whole file.
fn check(file: FileDe) -> Result<Editorial, &'static str> {
    if file.entries.len() > ENTRIES_MAX {
        return Err("too-many-entries");
    }
    let mut seen: HashSet<(AppId, EntryKind)> = HashSet::new();
    let (mut starters, mut new, mut featured, mut popular) = (0, 0, 0, 0);
    let mut entries = Vec::with_capacity(file.entries.len());
    for entry in file.entries {
        if !seen.insert((entry.id.clone(), entry.kind)) {
            return Err("duplicate-entry");
        }
        match entry.kind {
            EntryKind::Pick => {}
            EntryKind::Starter => starters += 1,
            EntryKind::New => new += 1,
            EntryKind::Featured => featured += 1,
            EntryKind::Popular => popular += 1,
        }
        if !(1..=SOURCES_MAX).contains(&entry.sources.len()) {
            return Err("sources");
        }
        let added = match (entry.kind, entry.added) {
            (EntryKind::New, Some(text)) => Some(added(&text).ok_or("added")?),
            (EntryKind::New, None) | (_, Some(_)) => return Err("added"),
            (_, None) => None,
        };
        let tagline = entry
            .tagline
            .map(|written| tagline(written.0).ok_or("tagline"))
            .transpose()?;
        entries.push(Entry {
            id: entry.id,
            kind: entry.kind,
            sources: entry
                .sources
                .into_iter()
                .map(|SourceDe::Pacman(source)| Source {
                    repo: source.repo,
                    package: source.package,
                })
                .collect(),
            tagline,
            added,
        });
    }
    if starters > SHELF_MAX {
        return Err("too-many-starters");
    }
    if new > SHELF_MAX {
        return Err("too-many-new");
    }
    if featured > FEATURED_MAX {
        return Err("too-many-featured");
    }
    if popular > SHELF_MAX {
        return Err("too-many-popular");
    }
    let collections = collections(file.collections, &entries)?;
    Ok(Editorial {
        entries,
        collections,
    })
}

/// The collections, checked against the file's `entries`: at most
/// [`COLLECTIONS_MAX`], each id [`collection_id`] and unique, each title a
/// tagline's text, each list of apps 1 to [`COLLECTION_APPS_MAX`] ids, each
/// once and each the id of an entry, whose match is the only way the app
/// shows.
fn collections(
    written: Vec<CollectionDe>,
    entries: &[Entry],
) -> Result<Vec<Collection>, &'static str> {
    if written.len() > COLLECTIONS_MAX {
        return Err("too-many-collections");
    }
    let known: HashSet<&AppId> = entries.iter().map(|entry| &entry.id).collect();
    let mut ids: HashSet<String> = HashSet::new();
    let mut collections = Vec::with_capacity(written.len());
    for collection in written {
        if !collection_id(&collection.id) || !ids.insert(collection.id.clone()) {
            return Err("collection-id");
        }
        let title = tagline(collection.title.0).ok_or("collection-title")?;
        if !(1..=COLLECTION_APPS_MAX).contains(&collection.apps.len()) {
            return Err("collection-apps");
        }
        let mut apps: Vec<AppId> = Vec::with_capacity(collection.apps.len());
        for app in collection.apps {
            if !known.contains(&app) || apps.contains(&app) {
                return Err("collection-apps");
            }
            apps.push(app);
        }
        collections.push(Collection {
            id: collection.id,
            title,
            apps,
        });
    }
    Ok(collections)
}

/// A collection's id: 1 to [`COLLECTION_ID_MAX`] bytes of `a-z`, `0-9` and
/// `-`, neither first nor last a `-`.
fn collection_id(id: &str) -> bool {
    (1..=COLLECTION_ID_MAX).contains(&id.len())
        && id
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        && !id.starts_with('-')
        && !id.ends_with('-')
}

/// A tagline's languages and texts: every key a [`Lang`] in its canonical
/// spelling (so `fr_FR` and `fr-FR` cannot both be there), `en` among them,
/// every text plain ([`plain_text`]).
fn tagline(pairs: Vec<(String, String)>) -> Option<Localized> {
    let mut tagline = Localized::new();
    let mut english = false;
    for (key, text) in pairs {
        let lang: Lang = key
            .parse()
            .ok()
            .filter(|lang: &Lang| lang.as_str() == key)?;
        english |= lang.as_str() == "en";
        if !plain_text(&text) {
            return None;
        }
        tagline.set(Some(lang), text);
    }
    english.then_some(tagline)
}

/// One line of plain text: 1 to [`TAGLINE_CHARS_MAX`] Unicode scalars and
/// at most [`TAGLINE_BYTES_MAX`] bytes, no whitespace at either end, and
/// only [`plain_char`]s. Refused, never stripped.
pub(super) fn plain_text(text: &str) -> bool {
    (1..=TAGLINE_CHARS_MAX).contains(&text.chars().count())
        && text.len() <= TAGLINE_BYTES_MAX
        && text.trim() == text
        && text.chars().all(plain_char)
}

/// Whether `c` may stand in plain text: not a control (Cc: C0 and C1, with
/// newline and tab), not a line or paragraph separator (Zl, Zp), and not a
/// format character (Cf: the bidi embeddings, overrides, isolates and
/// marks, the zero-width space, the word joiner and invisible operators,
/// the BOM, the soft hyphen, the Arabic letter mark, the tag characters…)
/// except ZWNJ (U+200C) and ZWJ (U+200D), which some scripts and emoji
/// sequences need. The categories are Unicode 17's (`unicode-properties`).
pub(crate) fn plain_char(c: char) -> bool {
    match c.general_category() {
        GeneralCategory::Control
        | GeneralCategory::LineSeparator
        | GeneralCategory::ParagraphSeparator => false,
        GeneralCategory::Format => matches!(c, '\u{200C}' | '\u{200D}'),
        _ => true,
    }
}

/// `YYYY-MM-DD` as days since 1970-01-01: ASCII digits, a real day (no
/// 2026-02-30), a year in [`ADDED_YEARS`].
fn added(text: &str) -> Option<i64> {
    let bytes = text.as_bytes();
    if !text.is_ascii() || bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }
    let number = |part: &str| -> Option<u32> {
        part.bytes()
            .all(|byte| byte.is_ascii_digit())
            .then(|| part.parse().ok())?
    };
    let (year, month, day) = (
        number(&text[..4])?,
        number(&text[5..7])?,
        number(&text[8..])?,
    );
    let year = i64::from(year);
    if !ADDED_YEARS.contains(&year) || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let days = days_from_civil(year, month, day);
    (civil_from_days(days) == (year, month, day)).then_some(days)
}
