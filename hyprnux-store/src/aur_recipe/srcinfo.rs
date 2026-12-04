//! The `.SRCINFO` reader: a recipe's announced metadata, typed and bounded.
//!
//! The format is what `makepkg --printsrcinfo` writes (pacman 7.1,
//! `scripts/libmakepkg/srcinfo.sh`): a `pkgbase = <name>` section, then one
//! `pkgname = <name>` section per package, each line `key = value` (one
//! value per line, tab-indented inside a section), blank lines between
//! sections and `#` comment lines. Array keys repeat; per-architecture keys
//! carry a suffix (`source_x86_64`, `sha256sums_x86_64`, `depends_aarch64`).
//! A key set in a `pkgname` section overrides the base's for that package;
//! `key = ` with no value is an override to nothing.
//!
//! The reader is strict and fails closed: a file over
//! [`SRCINFO_MAX_BYTES`], a line over [`SRCINFO_MAX_LINE`], more than
//! [`SRCINFO_MAX_VALUES`] values for one key of one section, more than
//! [`SRCINFO_MAX_PACKAGES`] packages, a byte that is not UTF-8, a control
//! character, an unknown key, a key in the wrong section, a single-valued
//! key twice, an architecture suffix the recipe does not list, a name, a
//! version, a dependency or a checksum of the wrong shape, or checksum
//! arrays whose lengths differ from their sources' are each an error, with
//! the line when there is one. An error never carries the file's text.
//! Free text (`pkgdesc`, `url`, `license`) is kept as untrusted text for
//! display; nothing is ever interpreted.

use std::collections::BTreeMap;
use std::fmt;

use crate::backend::pacman::vercmp::Depend;
use crate::ident::{AurBase, IdentError, PackageName, RecipeFileName};

use super::source::Source;
use super::sum::{Checksum, SumAlgo};

/// Largest `.SRCINFO` read: the per-file cap of a recipe file (9.2) and of
/// an evaluation's output (9.3).
pub const SRCINFO_MAX_BYTES: usize = 256 * 1024;
/// Longest line: a source URL is at most `URL_MAX` (2 KiB), plus its name
/// and fragment.
pub const SRCINFO_MAX_LINE: usize = 4096;
/// Most values of one key (one architecture) in one section.
pub const SRCINFO_MAX_VALUES: usize = 256;
/// Most `pkgname` sections.
pub const SRCINFO_MAX_PACKAGES: usize = 64;
/// Longest architecture name.
pub const ARCH_MAX: usize = 32;
/// Longest `pkgver`.
pub use crate::ident::PKGVER_MAX;

/// An architecture name of `arch` or of a key suffix: `[A-Za-z0-9_]`, 1 to
/// [`ARCH_MAX`] bytes.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Arch(String);

impl Arch {
    pub fn parse(text: &str) -> Option<Self> {
        let ok = !text.is_empty()
            && text.len() <= ARCH_MAX
            && text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
        ok.then(|| Self(text.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn is_any(&self) -> bool {
        self.0 == "any"
    }
}

impl fmt::Display for Arch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// `[epoch:]pkgver-pkgrel`, each part held to makepkg's lint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecipeVersion {
    pub epoch: Option<u32>,
    pub pkgver: String,
    pub pkgrel: String,
}

impl fmt::Display for RecipeVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(epoch) = self.epoch.filter(|epoch| *epoch > 0) {
            write!(f, "{epoch}:")?;
        }
        write!(f, "{}-{}", self.pkgver, self.pkgrel)
    }
}

/// The dependency-like arrays.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DepKind {
    Depends,
    Makedepends,
    Checkdepends,
    Optdepends,
    Provides,
    Conflicts,
    Replaces,
}

/// Every key `.SRCINFO` may hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Field {
    Pkgdesc,
    Pkgver,
    Pkgrel,
    Epoch,
    Url,
    Install,
    Changelog,
    Arch,
    Groups,
    License,
    Noextract,
    Options,
    Backup,
    Validpgpkeys,
    Source,
    Dep(DepKind),
    Sums(SumAlgo),
}

impl Field {
    fn from_key(key: &str) -> Option<Self> {
        Some(match key {
            "pkgdesc" => Self::Pkgdesc,
            "pkgver" => Self::Pkgver,
            "pkgrel" => Self::Pkgrel,
            "epoch" => Self::Epoch,
            "url" => Self::Url,
            "install" => Self::Install,
            "changelog" => Self::Changelog,
            "arch" => Self::Arch,
            "groups" => Self::Groups,
            "license" => Self::License,
            "noextract" => Self::Noextract,
            "options" => Self::Options,
            "backup" => Self::Backup,
            "validpgpkeys" => Self::Validpgpkeys,
            "source" => Self::Source,
            "depends" => Self::Dep(DepKind::Depends),
            "makedepends" => Self::Dep(DepKind::Makedepends),
            "checkdepends" => Self::Dep(DepKind::Checkdepends),
            "optdepends" => Self::Dep(DepKind::Optdepends),
            "provides" => Self::Dep(DepKind::Provides),
            "conflicts" => Self::Dep(DepKind::Conflicts),
            "replaces" => Self::Dep(DepKind::Replaces),
            other => Self::Sums(SumAlgo::from_key(other)?),
        })
    }

    /// One value at most (makepkg's `singlevalued`).
    fn single(self) -> bool {
        matches!(
            self,
            Self::Pkgdesc
                | Self::Pkgver
                | Self::Pkgrel
                | Self::Epoch
                | Self::Url
                | Self::Install
                | Self::Changelog
        )
    }

    /// Takes an `_<arch>` suffix (makepkg's `multivalued_arch_attrs`).
    fn per_arch(self) -> bool {
        matches!(self, Self::Source | Self::Dep(_) | Self::Sums(_))
    }

    /// May appear in a `pkgname` section (makepkg's package overrides).
    fn in_package(self) -> bool {
        match self {
            Self::Pkgdesc
            | Self::Url
            | Self::Install
            | Self::Changelog
            | Self::Arch
            | Self::Groups
            | Self::License
            | Self::Options
            | Self::Backup => true,
            Self::Dep(kind) => !matches!(kind, DepKind::Makedepends | DepKind::Checkdepends),
            _ => false,
        }
    }
}

/// Why a `.SRCINFO` was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ErrorKind {
    TooLarge,
    NotUtf8,
    LineTooLong,
    /// A control character (a tab is only taken as indentation).
    ControlChar,
    /// Not `key = value`.
    Syntax,
    UnknownKey,
    /// A key this section may not hold, or an architecture suffix on a key
    /// that takes none.
    NotAllowedHere,
    /// A key before the `pkgbase` line.
    OutsideSection,
    NoPkgbase,
    PkgbaseTwice,
    NoPackage,
    PackageTwice,
    TooManyPackages,
    /// A single-valued key given twice in one section.
    SingleTwice,
    TooManyValues,
    /// A required key (`pkgver`, `pkgrel`, `arch`) is missing.
    Missing(&'static str),
    BadName(IdentError),
    BadVersion,
    BadArch,
    /// A suffix for an architecture the section's `arch` does not list (or
    /// `any`).
    ArchNotListed,
    BadDepend,
    BadSum(SumAlgo),
    /// A value of the wrong shape for its key.
    BadValue(&'static str),
    /// A checksum array whose length is not its sources'.
    SumsLength {
        algo: SumAlgo,
        arch: Option<String>,
        sources: usize,
        sums: usize,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SrcinfoError {
    /// 1-based, when the error belongs to one line.
    pub line: Option<usize>,
    pub kind: ErrorKind,
}

impl SrcinfoError {
    fn at(line: usize, kind: ErrorKind) -> Self {
        Self {
            line: Some(line),
            kind,
        }
    }

    fn whole(kind: ErrorKind) -> Self {
        Self { line: None, kind }
    }
}

impl fmt::Display for SrcinfoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(line) = self.line {
            write!(f, "line {line}: ")?;
        }
        match &self.kind {
            ErrorKind::TooLarge => write!(f, "larger than {SRCINFO_MAX_BYTES} bytes"),
            ErrorKind::NotUtf8 => f.write_str("not UTF-8"),
            ErrorKind::LineTooLong => write!(f, "longer than {SRCINFO_MAX_LINE} bytes"),
            ErrorKind::ControlChar => f.write_str("a control character"),
            ErrorKind::Syntax => f.write_str("not of the form `key = value`"),
            ErrorKind::UnknownKey => f.write_str("an unknown key"),
            ErrorKind::NotAllowedHere => f.write_str("a key this section may not hold"),
            ErrorKind::OutsideSection => f.write_str("a key before `pkgbase`"),
            ErrorKind::NoPkgbase => f.write_str("no `pkgbase`"),
            ErrorKind::PkgbaseTwice => f.write_str("a second `pkgbase`"),
            ErrorKind::NoPackage => f.write_str("no `pkgname`"),
            ErrorKind::PackageTwice => f.write_str("a `pkgname` given twice"),
            ErrorKind::TooManyPackages => {
                write!(f, "more than {SRCINFO_MAX_PACKAGES} packages")
            }
            ErrorKind::SingleTwice => f.write_str("a single-valued key given twice"),
            ErrorKind::TooManyValues => {
                write!(f, "more than {SRCINFO_MAX_VALUES} values for one key")
            }
            ErrorKind::Missing(key) => write!(f, "no `{key}`"),
            ErrorKind::BadName(why) => write!(f, "a name that {why}"),
            ErrorKind::BadVersion => f.write_str("a malformed version"),
            ErrorKind::BadArch => f.write_str("a malformed architecture"),
            ErrorKind::ArchNotListed => f.write_str("an architecture `arch` does not list"),
            ErrorKind::BadDepend => f.write_str("a malformed dependency"),
            ErrorKind::BadSum(algo) => write!(f, "a malformed {} checksum", algo.name()),
            ErrorKind::BadValue(key) => write!(f, "a malformed `{key}`"),
            ErrorKind::SumsLength {
                algo,
                arch,
                sources,
                sums,
            } => {
                let suffix = arch
                    .as_ref()
                    .map(|arch| format!("_{arch}"))
                    .unwrap_or_default();
                write!(
                    f,
                    "{}{suffix} has {sums} entries for {sources} sources",
                    algo.key()
                )
            }
        }
    }
}

impl std::error::Error for SrcinfoError {}

/// The arrays of one key, by architecture: `None` is the plain key.
pub type PerArch<T> = BTreeMap<Option<Arch>, Vec<T>>;

/// The dependency arrays of a section, by kind and architecture.
type DepArrays = BTreeMap<(DepKind, Option<Arch>), Vec<Depend>>;

/// One `pkgname` section: its name and what it overrides.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SplitPackage {
    pub name: PackageName,
    /// `Some` when the package sets its own `arch`.
    pub arch: Option<Vec<Arch>>,
    /// `Some` when the package sets its own `install`, which replaces the
    /// base's.
    pub install: Option<RecipeFileName>,
    /// The dependency arrays this package sets, each replacing the base's
    /// array of the same key and architecture.
    overrides: DepArrays,
}

/// A parsed `.SRCINFO`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Srcinfo {
    pub base: AurBase,
    pub version: RecipeVersion,
    /// Untrusted text, for display only.
    pub description: Option<String>,
    /// Untrusted text, for display only (never fetched).
    pub url: Option<String>,
    pub arch: Vec<Arch>,
    /// Untrusted text, for display only.
    pub licenses: Vec<String>,
    pub install: Option<RecipeFileName>,
    /// The sources by architecture, each with its checksums.
    pub sources: PerArch<Source>,
    deps: DepArrays,
    /// Full fingerprints, upper-case hex.
    pub validpgpkeys: Vec<String>,
    pub packages: Vec<SplitPackage>,
}

impl Srcinfo {
    /// Reads `.SRCINFO` bytes, with every bound of the module docs.
    pub fn parse(bytes: &[u8]) -> Result<Self, SrcinfoError> {
        let raw = read_sections(bytes)?;
        build(raw)
    }

    /// Whether the recipe builds for `arch` (it lists it, or `any`).
    pub fn builds_for(&self, arch: &str) -> bool {
        self.arch
            .iter()
            .any(|listed| listed.is_any() || listed.as_str() == arch)
    }

    /// The sources makepkg uses on `arch`: the plain array, then the
    /// architecture's own when the recipe lists it.
    pub fn sources_for(&self, arch: &str) -> Vec<&Source> {
        self.sources
            .iter()
            .filter(|(key, _)| key.as_ref().is_none_or(|key| key.as_str() == arch))
            .flat_map(|(_, sources)| sources)
            .collect()
    }

    /// The base's array of `kind` on `arch` (plain, then the
    /// architecture's).
    pub fn base_deps(&self, kind: DepKind, arch: &str) -> Vec<&Depend> {
        [None, Arch::parse(arch)]
            .into_iter()
            .filter_map(|key| self.deps.get(&(kind, key)))
            .flatten()
            .collect()
    }

    /// A package's array of `kind` on `arch`: for the plain key and for the
    /// architecture's, its own when it sets one, else the base's.
    pub fn package_deps<'a>(
        &'a self,
        package: &'a SplitPackage,
        kind: DepKind,
        arch: &str,
    ) -> Vec<&'a Depend> {
        [None, Arch::parse(arch)]
            .into_iter()
            .filter_map(|key| {
                let key = (kind, key);
                package.overrides.get(&key).or_else(|| self.deps.get(&key))
            })
            .flatten()
            .collect()
    }

    /// The install script `package` gets: its own `install`, else the
    /// base's. pacman runs it as root when the package is installed.
    pub fn install_of<'a>(&'a self, package: &'a SplitPackage) -> Option<&'a RecipeFileName> {
        package.install.as_ref().or(self.install.as_ref())
    }

    /// Every file an `install` names, each once: the files pacman may run
    /// as root, whatever their names.
    pub fn install_files(&self) -> Vec<&RecipeFileName> {
        let mut files: Vec<&RecipeFileName> = Vec::new();
        for package in &self.packages {
            if let Some(file) = self.install_of(package) {
                if !files.contains(&file) {
                    files.push(file);
                }
            }
        }
        files
    }

    /// What a build on `arch` needs installed: the base's `depends` and
    /// `makedepends` and every package's `depends`, as makepkg gathers them
    /// across split packages, each entry once. `checkdepends` are left out:
    /// the store builds with `--nocheck`.
    pub fn build_needs(&self, arch: &str) -> Vec<(Depend, DepKind)> {
        let mut out: Vec<(Depend, DepKind)> = Vec::new();
        let mut push = |dep: &Depend, kind: DepKind| {
            if !out.iter().any(|(seen, _)| seen == dep) {
                out.push((dep.clone(), kind));
            }
        };
        for dep in self.base_deps(DepKind::Depends, arch) {
            push(dep, DepKind::Depends);
        }
        for package in &self.packages {
            for dep in self.package_deps(package, DepKind::Depends, arch) {
                push(dep, DepKind::Depends);
            }
        }
        for dep in self.base_deps(DepKind::Makedepends, arch) {
            push(dep, DepKind::Makedepends);
        }
        out
    }

    /// Whether one of this recipe's packages, at this recipe's version,
    /// meets `dep` on `arch`, by its name or a `provides`.
    pub fn meets(&self, dep: &Depend, arch: &str) -> bool {
        let version = self.version.to_string();
        self.packages.iter().any(|package| {
            let provides: Vec<Depend> = self
                .package_deps(package, DepKind::Provides, arch)
                .into_iter()
                .cloned()
                .collect();
            dep.is_met_by(&package.name, &version, &provides)
        })
    }
}

/// One `key = value` line as read.
#[derive(Debug)]
struct Entry {
    line: usize,
    value: String,
}

/// A section before typing: its header and its entries by key.
#[derive(Debug)]
struct RawSection {
    line: usize,
    name: String,
    entries: BTreeMap<(Field, Option<Arch>), Vec<Entry>>,
}

impl RawSection {
    fn new(line: usize, name: &str) -> Self {
        Self {
            line,
            name: name.to_string(),
            entries: BTreeMap::new(),
        }
    }

    fn values(&self, field: Field, arch: Option<&Arch>) -> Option<&[Entry]> {
        self.entries.get(&(field, arch.cloned())).map(Vec::as_slice)
    }

    fn single(&self, field: Field) -> Option<&Entry> {
        self.values(field, None).and_then(<[Entry]>::first)
    }
}

struct RawSrcinfo {
    base: RawSection,
    packages: Vec<RawSection>,
}

/// `key = value`, `key =` (an empty value), the key `[a-z0-9_]+`.
fn split_entry(text: &str) -> Option<(&str, &str)> {
    let (key, value) = match text.split_once(" = ") {
        Some((key, value)) => (key, value.trim_end_matches(' ')),
        None => (text.strip_suffix(" =")?, ""),
    };
    let key_ok = !key.is_empty()
        && key
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
    key_ok.then_some((key, value))
}

fn read_sections(bytes: &[u8]) -> Result<RawSrcinfo, SrcinfoError> {
    if bytes.len() > SRCINFO_MAX_BYTES {
        return Err(SrcinfoError::whole(ErrorKind::TooLarge));
    }
    let text = std::str::from_utf8(bytes).map_err(|_| SrcinfoError::whole(ErrorKind::NotUtf8))?;
    let mut base: Option<RawSection> = None;
    let mut packages: Vec<RawSection> = Vec::new();
    for (index, line) in text.split('\n').enumerate() {
        let number = index + 1;
        let fail = |kind| Err(SrcinfoError::at(number, kind));
        if line.len() > SRCINFO_MAX_LINE {
            return fail(ErrorKind::LineTooLong);
        }
        let body = line.trim_start_matches([' ', '\t']);
        if body.chars().any(char::is_control) {
            return fail(ErrorKind::ControlChar);
        }
        if body.is_empty() || body.starts_with('#') {
            continue;
        }
        let Some((key, value)) = split_entry(body) else {
            return fail(ErrorKind::Syntax);
        };
        match key {
            "pkgbase" => {
                if base.is_some() {
                    return fail(ErrorKind::PkgbaseTwice);
                }
                base = Some(RawSection::new(number, value));
            }
            "pkgname" => {
                if base.is_none() {
                    return fail(ErrorKind::OutsideSection);
                }
                if packages.len() == SRCINFO_MAX_PACKAGES {
                    return fail(ErrorKind::TooManyPackages);
                }
                if packages.iter().any(|package| package.name == value) {
                    return fail(ErrorKind::PackageTwice);
                }
                packages.push(RawSection::new(number, value));
            }
            _ => {
                let in_package = !packages.is_empty();
                let Some(section) = packages.last_mut().or(base.as_mut()) else {
                    return fail(ErrorKind::OutsideSection);
                };
                let (field, arch) =
                    field_of(key).ok_or(SrcinfoError::at(number, ErrorKind::UnknownKey))?;
                if (in_package && !field.in_package()) || (arch.is_some() && !field.per_arch()) {
                    return fail(ErrorKind::NotAllowedHere);
                }
                let values = section.entries.entry((field, arch)).or_default();
                if field.single() && !values.is_empty() {
                    return fail(ErrorKind::SingleTwice);
                }
                if values.len() == SRCINFO_MAX_VALUES {
                    return fail(ErrorKind::TooManyValues);
                }
                // `key = ` sets the key to nothing: kept as present, no value.
                if !value.is_empty() {
                    values.push(Entry {
                        line: number,
                        value: value.to_string(),
                    });
                }
            }
        }
    }
    let base = base.ok_or(SrcinfoError::whole(ErrorKind::NoPkgbase))?;
    if packages.is_empty() {
        return Err(SrcinfoError::whole(ErrorKind::NoPackage));
    }
    Ok(RawSrcinfo { base, packages })
}

/// A key and its architecture suffix: the key names have no `_`, so the
/// first `_` starts the suffix (`sha256sums_x86_64`).
fn field_of(key: &str) -> Option<(Field, Option<Arch>)> {
    match key.split_once('_') {
        Some((name, arch)) => Some((Field::from_key(name)?, Some(Arch::parse(arch)?))),
        None => Some((Field::from_key(key)?, None)),
    }
}

fn parse_arch_list(section: &RawSection) -> Result<Option<Vec<Arch>>, SrcinfoError> {
    let Some(entries) = section.values(Field::Arch, None) else {
        return Ok(None);
    };
    entries
        .iter()
        .map(|entry| {
            Arch::parse(&entry.value).ok_or(SrcinfoError::at(entry.line, ErrorKind::BadArch))
        })
        .collect::<Result<Vec<_>, _>>()
        .map(Some)
}

/// Every suffixed key of `section` names an architecture of `arch` (never
/// `any`): makepkg writes no other.
fn check_suffixes(section: &RawSection, arch: &[Arch]) -> Result<(), SrcinfoError> {
    for ((_, suffix), entries) in &section.entries {
        if let Some(suffix) = suffix {
            if suffix.is_any() || !arch.contains(suffix) {
                let line = entries.first().map_or(section.line, |entry| entry.line);
                return Err(SrcinfoError::at(line, ErrorKind::ArchNotListed));
            }
        }
    }
    Ok(())
}

fn parse_deps(section: &RawSection) -> Result<DepArrays, SrcinfoError> {
    let mut out = BTreeMap::new();
    for ((field, arch), entries) in &section.entries {
        let Field::Dep(kind) = field else { continue };
        let deps = entries
            .iter()
            .map(|entry| {
                Depend::parse(&entry.value)
                    .ok_or(SrcinfoError::at(entry.line, ErrorKind::BadDepend))
            })
            .collect::<Result<Vec<_>, _>>()?;
        out.insert((*kind, arch.clone()), deps);
    }
    Ok(out)
}

fn parse_name(line: usize, text: &str) -> Result<PackageName, SrcinfoError> {
    text.parse()
        .map_err(|why| SrcinfoError::at(line, ErrorKind::BadName(why)))
}

/// makepkg's `lint_one_pkgver`, `lint_pkgrel` and `lint_epoch`.
fn parse_version(base: &RawSection) -> Result<RecipeVersion, SrcinfoError> {
    let pkgver = base
        .single(Field::Pkgver)
        .ok_or(SrcinfoError::whole(ErrorKind::Missing("pkgver")))?;
    let pkgver_ok = pkgver.value.len() <= PKGVER_MAX
        && pkgver
            .value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'+'));
    if !pkgver_ok {
        return Err(SrcinfoError::at(pkgver.line, ErrorKind::BadVersion));
    }
    let pkgrel = base
        .single(Field::Pkgrel)
        .ok_or(SrcinfoError::whole(ErrorKind::Missing("pkgrel")))?;
    let digits = |text: &str| {
        !text.is_empty() && text.len() <= 9 && text.bytes().all(|b| b.is_ascii_digit())
    };
    let pkgrel_ok = match pkgrel.value.split_once('.') {
        Some((major, minor)) => digits(major) && digits(minor),
        None => digits(&pkgrel.value),
    };
    if !pkgrel_ok {
        return Err(SrcinfoError::at(pkgrel.line, ErrorKind::BadVersion));
    }
    let epoch = match base.single(Field::Epoch) {
        Some(entry) if digits(&entry.value) => Some(
            entry
                .value
                .parse()
                .map_err(|_| SrcinfoError::at(entry.line, ErrorKind::BadVersion))?,
        ),
        Some(entry) => return Err(SrcinfoError::at(entry.line, ErrorKind::BadVersion)),
        None => None,
    };
    Ok(RecipeVersion {
        epoch,
        pkgver: pkgver.value.clone(),
        pkgrel: pkgrel.value.clone(),
    })
}

/// Each architecture group's sources, paired by index with every checksum
/// array the group sets. An array of another length is an error.
fn pair_sources(base: &RawSection) -> Result<PerArch<Source>, SrcinfoError> {
    let mut groups: Vec<Option<Arch>> = base
        .entries
        .keys()
        .filter(|(field, _)| matches!(field, Field::Source | Field::Sums(_)))
        .map(|(_, arch)| arch.clone())
        .collect();
    groups.sort();
    groups.dedup();
    let mut out = PerArch::new();
    for arch in groups {
        let mut sources: Vec<Source> = base
            .values(Field::Source, arch.as_ref())
            .unwrap_or_default()
            .iter()
            .map(|entry| Source::parse(&entry.value))
            .collect();
        for algo in SumAlgo::ALL {
            let Some(sums) = base.values(Field::Sums(algo), arch.as_ref()) else {
                continue;
            };
            if sums.len() != sources.len() {
                return Err(SrcinfoError::whole(ErrorKind::SumsLength {
                    algo,
                    arch: arch.as_ref().map(|arch| arch.as_str().to_string()),
                    sources: sources.len(),
                    sums: sums.len(),
                }));
            }
            for (source, entry) in sources.iter_mut().zip(sums) {
                let sum = Checksum::parse(algo, &entry.value)
                    .map_err(|_| SrcinfoError::at(entry.line, ErrorKind::BadSum(algo)))?;
                source.sums.push(sum);
            }
        }
        if !sources.is_empty() {
            out.insert(arch, sources);
        }
    }
    Ok(out)
}

fn text_values(section: &RawSection, field: Field) -> Vec<String> {
    section
        .values(field, None)
        .unwrap_or_default()
        .iter()
        .map(|entry| entry.value.clone())
        .collect()
}

fn build(raw: RawSrcinfo) -> Result<Srcinfo, SrcinfoError> {
    let RawSrcinfo { base, packages } = raw;
    // The untrusted edge of the base's name: aurweb's rule.
    let name: AurBase = base
        .name
        .parse()
        .map_err(|why| SrcinfoError::at(base.line, ErrorKind::BadName(why)))?;
    let version = parse_version(&base)?;
    let arch = match parse_arch_list(&base)? {
        Some(arch) if !arch.is_empty() => arch,
        _ => return Err(SrcinfoError::whole(ErrorKind::Missing("arch"))),
    };
    check_suffixes(&base, &arch)?;
    let install = match base.single(Field::Install) {
        Some(entry) => Some(
            entry
                .value
                .parse()
                .map_err(|_| SrcinfoError::at(entry.line, ErrorKind::BadValue("install")))?,
        ),
        None => None,
    };
    let validpgpkeys = text_values(&base, Field::Validpgpkeys);
    if let Some(bad) = base
        .values(Field::Validpgpkeys, None)
        .unwrap_or_default()
        .iter()
        .find(|entry| {
            entry.value.len() != 40 || !entry.value.bytes().all(|b| b.is_ascii_hexdigit())
        })
    {
        return Err(SrcinfoError::at(
            bad.line,
            ErrorKind::BadValue("validpgpkeys"),
        ));
    }
    let mut split = Vec::with_capacity(packages.len());
    for package in &packages {
        let package_arch = parse_arch_list(package)?;
        if package_arch.as_ref().is_some_and(Vec::is_empty) {
            return Err(SrcinfoError::at(package.line, ErrorKind::Missing("arch")));
        }
        check_suffixes(package, package_arch.as_deref().unwrap_or(&arch))?;
        let install = match package.single(Field::Install) {
            Some(entry) => Some(
                entry
                    .value
                    .parse::<RecipeFileName>()
                    .map_err(|_| SrcinfoError::at(entry.line, ErrorKind::BadValue("install")))?,
            ),
            None => None,
        };
        split.push(SplitPackage {
            name: parse_name(package.line, &package.name)?,
            arch: package_arch,
            install,
            overrides: parse_deps(package)?,
        });
    }
    Ok(Srcinfo {
        base: name,
        version,
        description: base.single(Field::Pkgdesc).map(|entry| entry.value.clone()),
        url: base.single(Field::Url).map(|entry| entry.value.clone()),
        arch,
        licenses: text_values(&base, Field::License),
        install,
        sources: pair_sources(&base)?,
        deps: parse_deps(&base)?,
        validpgpkeys: validpgpkeys
            .into_iter()
            .map(|key| key.to_ascii_uppercase())
            .collect(),
        packages: split,
    })
}
