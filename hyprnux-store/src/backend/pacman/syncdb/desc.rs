//! One `desc` file: the sections the early check uses, bounded.
//!
//! The format (libalpm, `lib/libalpm/be_sync.c`, `be_local.c`): a section is
//! a header line `%NAME%`, its lines, then a blank line. Sections that are
//! not read are skipped by their header alone; their lines are bounded by
//! the size of the whole file.
//!
//! **A header is only recognised at the top level**, at the start of the
//! file or after a blank line. libalpm reads a list up to its blank line and
//! a single-value key as exactly one line, so a header-shaped line anywhere
//! else is an item or a value to it, and a key to a reader that switches
//! sections on sight: the two would read different facts out of one file. The
//! whole `desc` is then not usable ([`parse`] gives `Ok(None)`): an incoming
//! package that is skipped is not found and the check defers, an installed
//! one that is skipped can only hide a conflict.

use super::{
    Bound, CatalogFacts, Conflict, LicenseText, LocalFacts, PackageDetails, PackageRecord, Skipped,
    MAX_BUILD_DATE, MAX_GROUPS, MAX_LICENSES, MAX_LINE_BYTES, MAX_PGPSIG_BYTES, MAX_SECTION_ITEMS,
};
use crate::backend::pacman::questions::{scan_output, ShownText};
use crate::backend::pacman::vercmp::{without_description, Depend};
use crate::backend::types::InstallReason;
use crate::ident::{GroupName, PackageName};

/// Longest version kept: real ones are under 40 bytes.
const MAX_VERSION_BYTES: usize = 128;

/// A header line is `%` + upper case letters and digits + `%`.
const MAX_HEADER_BYTES: usize = 32;

/// Which sections a reading keeps. [`Fields::Early`] is the early check's
/// narrow set; [`Fields::Details`] adds what the keyring pre-step reads of
/// one package; [`Fields::Catalog`] adds what the store's lists show
/// (`%DESC%`, the sizes, `%GROUPS%`, `%LICENSE%`, `%BUILDDATE%`, `%URL%`,
/// `%REASON%`, `%INSTALLDATE%`, `%BASE%`). The grammar is the same; the sections
/// only one of them reads are skipped by the others, exactly as any unknown
/// section, so the early check reads what it always read.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Fields {
    Early,
    Details,
    Catalog,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    /// Before the first header, or after a blank line.
    None,
    /// A header this reading does not use.
    Other,
    Name,
    Version,
    Provides,
    Conflicts,
    Replaces,
    // Read by `Fields::Details` only.
    Filename,
    PgpSig,
    Sha256Sum,
    Depends,
    // Read by `Fields::Catalog` only; a fault in one of them costs the
    // package's facts, never the package (see `Section::is_soft`).
    Desc,
    CompressedSize,
    InstalledSize,
    Size,
    Groups,
    License,
    BuildDate,
    Reason,
    InstallDate,
    Url,
    Base,
}

impl Section {
    fn of(header: &[u8], fields: Fields) -> Self {
        match (header, fields) {
            (b"NAME", _) => Self::Name,
            (b"VERSION", _) => Self::Version,
            (b"PROVIDES", _) => Self::Provides,
            (b"CONFLICTS", _) => Self::Conflicts,
            (b"REPLACES", _) => Self::Replaces,
            (b"FILENAME", Fields::Details) => Self::Filename,
            (b"PGPSIG", Fields::Details) => Self::PgpSig,
            (b"SHA256SUM", Fields::Details) => Self::Sha256Sum,
            (b"DEPENDS", Fields::Details) => Self::Depends,
            (b"DESC", Fields::Catalog) => Self::Desc,
            (b"CSIZE", Fields::Catalog) => Self::CompressedSize,
            (b"ISIZE", Fields::Catalog) => Self::InstalledSize,
            (b"SIZE", Fields::Catalog) => Self::Size,
            (b"GROUPS", Fields::Catalog) => Self::Groups,
            (b"LICENSE", Fields::Catalog) => Self::License,
            (b"BUILDDATE", Fields::Catalog) => Self::BuildDate,
            (b"REASON", Fields::Catalog) => Self::Reason,
            (b"INSTALLDATE", Fields::Catalog) => Self::InstallDate,
            (b"URL", Fields::Catalog) => Self::Url,
            (b"BASE", Fields::Catalog) => Self::Base,
            _ => Self::Other,
        }
    }

    /// A section only the catalog reading keeps: a line it cannot take (too
    /// long, not UTF-8), a section given twice or too many lines make the
    /// package's facts unusable, not the `desc`. The other readings never
    /// have one.
    fn is_soft(self) -> bool {
        matches!(
            self,
            Self::Desc
                | Self::CompressedSize
                | Self::InstalledSize
                | Self::Size
                | Self::Groups
                | Self::License
                | Self::BuildDate
                | Self::Reason
                | Self::InstallDate
                | Self::Url
                | Self::Base
        )
    }

    fn is_read(self) -> bool {
        !matches!(self, Self::None | Self::Other)
    }

    /// The longest line kept: a signature is one long base64 line.
    fn max_line(self) -> usize {
        match self {
            Self::PgpSig => MAX_PGPSIG_BYTES,
            _ => MAX_LINE_BYTES,
        }
    }
}

/// The one grammar, for every reading: calls `on_line` with each line of a
/// read section, as UTF-8. `Ok(false)` is a file that is not usable (a
/// section given twice, a header-shaped line inside a section, a line that
/// is not UTF-8 in a section that is read); `Err` is a bound hit.
fn walk<'a>(
    bytes: &'a [u8],
    fields: Fields,
    on_line: impl FnMut(Section, &'a str),
) -> Result<bool, Bound> {
    // Only the catalog reading has soft sections, so this is never called.
    walk_with(bytes, fields, on_line, |_| {})
}

/// [`walk`], where a fault in a soft section (see [`Section::is_soft`]) is
/// reported to `on_fault` and the section skipped, instead of ending the
/// read.
fn walk_with<'a>(
    bytes: &'a [u8],
    fields: Fields,
    mut on_line: impl FnMut(Section, &'a str),
    mut on_fault: impl FnMut(Section),
) -> Result<bool, Bound> {
    let mut seen = 0u32;
    let mut section = Section::None;
    let mut items = 0;
    for line in bytes.split(|byte| *byte == b'\n') {
        if line.is_empty() {
            section = Section::None;
            continue;
        }
        if let Some(header) = header_of(line) {
            if section != Section::None {
                // An item or a value to libalpm, a key to us: not trusted.
                return Ok(false);
            }
            section = Section::of(header, fields);
            items = 0;
            if section.is_read() {
                let bit = 1 << section as u32;
                if seen & bit != 0 {
                    if section.is_soft() {
                        on_fault(section);
                        section = Section::Other;
                        continue;
                    }
                    return Ok(false);
                }
                seen |= bit;
            }
            continue;
        }
        if !section.is_read() {
            continue;
        }
        if line.len() > section.max_line() {
            if section.is_soft() {
                on_fault(section);
                continue;
            }
            return Err(Bound::LineBytes);
        }
        items += 1;
        if items > MAX_SECTION_ITEMS {
            if section.is_soft() {
                on_fault(section);
                continue;
            }
            return Err(Bound::SectionItems);
        }
        let Ok(text) = std::str::from_utf8(line) else {
            if section.is_soft() {
                on_fault(section);
                continue;
            }
            return Ok(false);
        };
        on_line(section, text);
    }
    Ok(true)
}

/// What a usable `desc` gave.
pub(super) struct Parsed {
    pub record: PackageRecord,
    pub ignored_items: usize,
}

/// Reads a `desc` for the early check. `Ok(None)` is a file that is not
/// usable: no single valid name or version, a section given twice, a
/// header-shaped line inside a section, or a line that is not UTF-8 in a
/// section that is read. `Err` is a bound hit.
pub(super) fn parse(bytes: &[u8]) -> Result<Option<Parsed>, Bound> {
    let mut names: Vec<&str> = Vec::new();
    let mut versions: Vec<&str> = Vec::new();
    let mut provides = Vec::new();
    let mut conflicts = Vec::new();
    let mut replaces = Vec::new();
    let mut ignored_items = 0;
    let usable = walk(bytes, Fields::Early, |section, text| match section {
        Section::Name => names.push(text),
        Section::Version => versions.push(text),
        Section::Provides => match provided_name(text) {
            Some(name) => provides.push(name),
            None => ignored_items += 1,
        },
        Section::Conflicts => match split_dependency(text) {
            Some((name, constrained)) => conflicts.push(Conflict { name, constrained }),
            None => ignored_items += 1,
        },
        Section::Replaces => match split_dependency(text) {
            Some((name, _)) => replaces.push(name),
            None => ignored_items += 1,
        },
        _ => {}
    })?;
    if !usable {
        return Ok(None);
    }
    let Some((name, version)) = identity(&names, &versions) else {
        return Ok(None);
    };
    Ok(Some(Parsed {
        record: PackageRecord {
            name,
            version,
            provides,
            conflicts,
            replaces,
        },
        ignored_items,
    }))
}

/// Reads a `desc` with [`Fields::Details`]: what the keyring pre-step
/// checks of one package. The same rules as [`parse`], plus: the new single
/// values (`%FILENAME%`, `%PGPSIG%`, `%SHA256SUM%`) are at most one line
/// each, else the file is not usable. Every list keeps its constraints
/// ([`Depend`]); an item that is not understood is counted in
/// [`PackageDetails::unreadable_items`], which the caller refuses on: a
/// dropped `%DEPENDS%` item would hide a dependency.
pub(super) fn parse_details(bytes: &[u8]) -> Result<Option<PackageDetails>, Bound> {
    let mut names: Vec<&str> = Vec::new();
    let mut versions: Vec<&str> = Vec::new();
    let mut filenames: Vec<&str> = Vec::new();
    let mut signatures: Vec<&str> = Vec::new();
    let mut sums: Vec<&str> = Vec::new();
    let (mut depends, mut provides, mut conflicts, mut replaces) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let mut unreadable_items = 0;
    let usable = walk(bytes, Fields::Details, |section, text| {
        let list = match section {
            Section::Name => return names.push(text),
            Section::Version => return versions.push(text),
            Section::Filename => return filenames.push(text),
            Section::PgpSig => return signatures.push(text),
            Section::Sha256Sum => return sums.push(text),
            Section::Depends => &mut depends,
            Section::Provides => &mut provides,
            Section::Conflicts => &mut conflicts,
            Section::Replaces => &mut replaces,
            _ => return,
        };
        match Depend::parse(text) {
            Some(depend) => list.push(depend),
            None => unreadable_items += 1,
        }
    })?;
    if !usable || filenames.len() > 1 || signatures.len() > 1 || sums.len() > 1 {
        return Ok(None);
    }
    let Some((name, version)) = identity(&names, &versions) else {
        return Ok(None);
    };
    let first = |values: &[&str]| values.first().map(|value| value.to_string());
    let sizes = parse_catalog(bytes).map(|read| read.facts);
    Ok(Some(PackageDetails {
        name,
        version,
        filename: first(&filenames),
        pgpsig: first(&signatures),
        sha256sum: first(&sums),
        download_bytes: sizes.as_ref().and_then(|facts| facts.download_bytes),
        installed_bytes: sizes.as_ref().and_then(|facts| facts.installed_bytes),
        depends,
        provides,
        conflicts,
        replaces,
        unreadable_items,
    }))
}

/// What the catalog reading took from one `desc`.
pub(super) struct CatalogRead {
    pub facts: CatalogFacts,
    pub reason: InstallReason,
    /// `%REASON%` said something other than `0` or `1`.
    pub odd_reason: bool,
    /// `%INSTALLDATE%`, in seconds since the epoch: installed entries only.
    pub install_date: Option<u64>,
    /// `%BASE%`, the package base the package was built from, when it is a
    /// single valid name: installed entries only (a sync entry's is dropped
    /// with the facts it is not part of).
    pub base: Option<PackageName>,
}

impl CatalogRead {
    pub fn into_local(self) -> LocalFacts {
        LocalFacts {
            // libalpm reads `IgnoreGroup` against the sync entry: an
            // installed package's groups are not kept.
            // Nor its address: only an offered one is compared.
            catalog: CatalogFacts {
                groups: Vec::new(),
                url: None,
                ..self.facts
            },
            reason: self.reason,
            odd_reason: self.odd_reason,
            install_date: self.install_date,
            base: self.base,
        }
    }
}

/// Reads the facts the store's lists show out of a `desc`: `%DESC%`, the
/// download size (`%CSIZE%`), the installed size (`%ISIZE%` of a sync entry,
/// `%SIZE%` of a local one), `%GROUPS%` (read for the sync entries),
/// `%LICENSE%`, `%BUILDDATE%`, `%URL%`, `%REASON%`, `%INSTALLDATE%` and
/// `%BASE%` (a local one).
/// The same grammar and walk as [`parse`], so the same files are usable; the
/// caller has already read the identity with [`parse`].
///
/// `None` when a fact cannot be taken: a line too long or not UTF-8, a
/// section given twice, a single value on more than one line, more than
/// [`MAX_GROUPS`] groups or one that is not a [`GroupName`], more than
/// [`MAX_LICENSES`] licenses or one that is not a [`LicenseText`]. Then none
/// of the package's facts is kept, and the package itself still is. A number
/// that is not one is only a missing size or date, and a `%BUILDDATE%` that
/// is not plain digits, is zero or lies past [`MAX_BUILD_DATE`] is a missing
/// date. `%BASE%` is lenient: a line too long or not UTF-8, a section given
/// twice or on several lines, or a name that is not valid is only a missing
/// base, never the loss of the other facts (the root helper's own reading of
/// the sizes goes through here). `%REASON%` is `0` (explicit) or
/// `1` (dependency); absent is explicit, and any other value is explicit too
/// but flagged, so an installed package is never hidden.
pub(super) fn parse_catalog(bytes: &[u8]) -> Option<CatalogRead> {
    let mut summaries: Vec<&str> = Vec::new();
    let mut compressed: Vec<&str> = Vec::new();
    let mut installed: Vec<&str> = Vec::new();
    let mut sizes: Vec<&str> = Vec::new();
    let mut groups: Vec<&str> = Vec::new();
    let mut licenses: Vec<&str> = Vec::new();
    let mut builds: Vec<&str> = Vec::new();
    let mut reasons: Vec<&str> = Vec::new();
    let mut dates: Vec<&str> = Vec::new();
    let mut urls: Vec<&str> = Vec::new();
    let mut bases: Vec<&str> = Vec::new();
    let mut faulty = false;
    let mut base_faulty = false;
    let usable = walk_with(
        bytes,
        Fields::Catalog,
        |section, text| match section {
            Section::Desc => summaries.push(text),
            Section::CompressedSize => compressed.push(text),
            Section::InstalledSize => installed.push(text),
            Section::Size => sizes.push(text),
            Section::Groups => groups.push(text),
            Section::License => licenses.push(text),
            Section::BuildDate => builds.push(text),
            Section::Reason => reasons.push(text),
            Section::InstallDate => dates.push(text),
            Section::Url => urls.push(text),
            Section::Base => bases.push(text),
            _ => {}
        },
        |section| match section {
            Section::Base => base_faulty = true,
            _ => faulty = true,
        },
    );
    if faulty || !matches!(usable, Ok(true)) {
        return None;
    }
    fn one<'a>(values: &[&'a str]) -> Option<Option<&'a str>> {
        match values {
            [] => Some(None),
            [one] => Some(Some(*one)),
            _ => None,
        }
    }
    let number = |value: Option<&str>| value.and_then(|text| text.parse::<u64>().ok());
    let summary = one(&summaries)?.and_then(clean_summary);
    let download_bytes = number(one(&compressed)?);
    let installed_bytes = number(one(&installed)?.or(one(&sizes)?));
    let install_date = number(one(&dates)?);
    let build_date = one(&builds)?.and_then(build_date);
    let base = match bases.as_slice() {
        [base] if !base_faulty => base.parse().ok(),
        _ => None,
    };
    // Only ever compared (a line is capped already): a doubled address is
    // dropped, never the rest of the facts.
    let url = match urls.as_slice() {
        [url] => Some((*url).to_owned()),
        _ => None,
    };
    if groups.len() > MAX_GROUPS || licenses.len() > MAX_LICENSES {
        return None;
    }
    let licenses = licenses
        .into_iter()
        .map(LicenseText::new)
        .collect::<Option<Vec<_>>>()?;
    let groups = groups
        .into_iter()
        .map(|group| group.parse::<GroupName>().ok())
        .collect::<Option<Vec<_>>>()?;
    let (reason, odd_reason) = match one(&reasons)? {
        None | Some("0") => (InstallReason::Explicit, false),
        Some("1") => (InstallReason::Dependency, false),
        Some(_) => (InstallReason::Explicit, true),
    };
    Some(CatalogRead {
        facts: CatalogFacts {
            summary,
            download_bytes,
            installed_bytes,
            groups,
            licenses,
            build_date,
            url,
        },
        reason,
        odd_reason,
        install_date,
        base,
    })
}

/// A `%BUILDDATE%`: seconds since the epoch, written as plain decimal digits
/// (`u64::parse` would also take a `+`), not zero (pacman's own "unknown")
/// and not past [`MAX_BUILD_DATE`], so nothing sorts as newer than anything
/// real and no later arithmetic can overflow.
fn build_date(text: &str) -> Option<u64> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let seconds: u64 = text.parse().ok()?;
    (1..=MAX_BUILD_DATE).contains(&seconds).then_some(seconds)
}

/// A `%DESC%` line for display: through the output scanner (no escape
/// sequence, control character or direction override), trimmed and capped.
fn clean_summary(text: &str) -> Option<ShownText> {
    let cleaned = scan_output(text.as_bytes()).lines.into_iter().next()?;
    let cleaned = cleaned.trim();
    (!cleaned.is_empty()).then(|| ShownText::new(cleaned))
}

/// The single valid name and plain version, else `None`.
fn identity(names: &[&str], versions: &[&str]) -> Option<(PackageName, ShownText)> {
    let ([name], [version]) = (names, versions) else {
        return None;
    };
    Some((name.parse().ok()?, shown_version(version)?))
}

impl Parsed {
    /// The items of the lists kept, which the readers hold in memory.
    pub fn list_items(&self) -> usize {
        let record = &self.record;
        record.provides.len() + record.conflicts.len() + record.replaces.len()
    }
}

/// Whether `folder` (a package folder of the local database, or the folder
/// of a sync database entry) is `<name>-<version>` for `record`. libalpm
/// takes a package's identity from the folder and refuses one whose
/// `%NAME%` or `%VERSION%` disagrees, so a record under another folder is
/// not the package pacman would see.
pub(super) fn is_folder_of(folder: &[u8], record: &PackageRecord) -> bool {
    folder
        .strip_prefix(record.name.as_str().as_bytes())
        .and_then(|rest| rest.strip_prefix(b"-"))
        .is_some_and(|version| version == record.version.as_str().as_bytes())
}

/// Adds what `parsed` left out to `skipped`; a `None` is a skipped entry.
pub(super) fn count(parsed: &Option<Parsed>, skipped: &mut Skipped) {
    match parsed {
        Some(parsed) => skipped.items += parsed.ignored_items,
        None => skipped.entries += 1,
    }
}

/// `NAME` out of `%NAME%`.
fn header_of(line: &[u8]) -> Option<&[u8]> {
    let inner = line.strip_prefix(b"%")?.strip_suffix(b"%")?;
    (!inner.is_empty()
        && line.len() <= MAX_HEADER_BYTES
        && inner
            .iter()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit()))
    .then_some(inner)
}

/// A dependency string split into its name and whether it has a version
/// constraint: `jack` is `(jack, false)`, `foo<2.0` and `foo=1:2` are
/// `(foo, true)`, `foo: a description` is `(foo, false)`. The version is
/// never read. `None` when the name is not a [`PackageName`] (a space, an
/// empty name).
pub(super) fn split_dependency(text: &str) -> Option<(PackageName, bool)> {
    let text = without_description(text);
    match text.find(['<', '>', '=']) {
        Some(at) => Some((text[..at].parse().ok()?, true)),
        None => Some((text.parse().ok()?, false)),
    }
}

/// The name of a `%PROVIDES%` item: `libjack.so=0-64` provides `libjack.so`.
/// Only `=` may follow the name; `<` or `>` is not a provision.
pub(super) fn provided_name(text: &str) -> Option<PackageName> {
    let text = without_description(text);
    let name = match text.find(['<', '>', '=']) {
        Some(at) if text.as_bytes()[at] == b'=' => &text[..at],
        Some(_) => return None,
        None => text,
    };
    name.parse().ok()
}

/// A version as written, when it is plain: ASCII letters, digits and
/// `. _ + ~ : -`, not empty, not long.
fn shown_version(text: &str) -> Option<ShownText> {
    let plain = !text.is_empty()
        && text.len() <= MAX_VERSION_BYTES
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._+~:-".contains(&byte));
    plain.then(|| ShownText::new(text))
}
