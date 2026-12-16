//! Validated identifiers: the only way a package or repository name reaches
//! an argv.
//!
//! Each type can only be built by parsing, so a value that exists is a value
//! that is safe to put after `--` on a pacman command line: no option
//! lookalike, no path separator, no space, no control character. Cache and
//! state files deserialize through the same parsers (`serde(try_from)`),
//! never through a plain derive.

use std::fmt;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// Longest package name accepted. makepkg's lint sets no limit; the cap is
/// ours: the longest file name Linux allows, which a package file name
/// (`name-version-release-arch.pkg.tar.zst`) can never exceed anyway.
pub const PACKAGE_NAME_MAX: usize = 255;

/// Longest repository name accepted: a sync database is a file named
/// `<repo>.db` (plus a `.sig` and a temporary suffix while it is replaced),
/// which must stay under the file name limit.
pub const REPO_NAME_MAX: usize = 128;

/// Longest package group accepted: the same cap as a package name.
pub const GROUP_NAME_MAX: usize = 255;

/// Longest [`PackageFileName`]: room is left under the 255-byte file name
/// limit for the `.sig` beside it and that file's temporary name.
pub const PACKAGE_FILE_NAME_MAX: usize = 200;

/// The endings a [`PackageFileName`] may have: the compressions Arch
/// packages are built with (zstd today, xz before).
pub const PACKAGE_FILE_SUFFIXES: &[&str] = &[".pkg.tar.zst", ".pkg.tar.xz"];

/// Longest [`RecipeFileName`].
#[cfg_attr(not(test), allow(dead_code))]
pub const RECIPE_FILE_NAME_MAX: usize = 128;

/// Shortest and longest [`TransactionId`]: 8 to 32 random bytes in hex.
pub const TRANSACTION_ID_MIN: usize = 16;
pub const TRANSACTION_ID_MAX: usize = 64;

/// Exactly the length of an [`ActionId`]: 16 random bytes in hex.
pub const ACTION_ID_LEN: usize = 32;

/// Longest [`AppId`]: Flatpak's limit on an application id, which no
/// AppStream id the store merges with a Flatpak one may exceed.
pub const APP_ID_MAX: usize = 255;

/// Why a string is not an identifier.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IdentError {
    Empty,
    TooLong {
        max: usize,
    },
    TooShort {
        min: usize,
    },
    /// The first character is one that would read as an option (`-`) or a
    /// hidden / relative path (`.`).
    BadStart(char),
    /// A character outside the allowed set (not ASCII included).
    BadChar(char),
    /// A name reserved by pacman itself.
    Reserved(&'static str),
    /// A `repo/name` without its `/`.
    MissingSlash,
    /// A file name that does not end like a package file
    /// ([`PACKAGE_FILE_SUFFIXES`]).
    NotAPackageFile,
    /// The last character may not end the identifier (a trailing `.`).
    BadEnd(char),
    /// Two separators in a row (`..`): a dotted id has no empty part.
    EmptyPart,
    /// A dotted id with fewer parts than its rule needs.
    TooFewParts {
        min: usize,
    },
    /// Not one of a closed set of names.
    Unknown,
    /// No letter at all (a snap name of digits only).
    NoLetter,
    /// A name that reads as a version or an architecture
    /// (`Foo-12-3.AppImage`, `Foo-x86_64.AppImage`).
    Versioned,
    /// A collision counter below 2 or with a leading zero (`Foo-1.AppImage`).
    BadCounter,
}

impl fmt::Display for IdentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => f.write_str("is empty"),
            Self::TooLong { max } => write!(f, "is longer than {max} bytes"),
            Self::TooShort { min } => write!(f, "is shorter than {min} bytes"),
            Self::BadStart(c) => write!(f, "may not start with {c:?}"),
            Self::BadChar(c) => write!(f, "contains {c:?}"),
            Self::Reserved(name) => write!(f, "is the reserved name {name:?}"),
            Self::MissingSlash => f.write_str("is not of the form repo/name"),
            Self::NotAPackageFile => f.write_str("is not the name of a package file"),
            Self::BadEnd(c) => write!(f, "may not end with {c:?}"),
            Self::EmptyPart => f.write_str("has an empty part between two dots"),
            Self::TooFewParts { min } => write!(f, "has fewer than {min} dotted parts"),
            Self::Unknown => f.write_str("is not a known name"),
            Self::NoLetter => f.write_str("has no letter"),
            Self::Versioned => f.write_str("names a version or an architecture"),
            Self::BadCounter => f.write_str("has a counter below 2 or with a leading zero"),
        }
    }
}

impl std::error::Error for IdentError {}

/// A package name as pacman and makepkg accept it.
///
/// The rule is makepkg's `lint_one_pkgname`
/// (`/usr/share/makepkg/lint_pkgbuild/pkgname.sh`, pacman 7.1): not empty,
/// not starting with `-` or `.`, ASCII only, and every character in
/// `[[:alnum:]+_.@-]`. Upper case is allowed there, so it is here; the
/// length cap is [`PACKAGE_NAME_MAX`].
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct PackageName(String);

impl PackageName {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for PackageName {
    type Err = IdentError;

    fn from_str(text: &str) -> Result<Self, IdentError> {
        plain_file_name(text, PACKAGE_NAME_MAX, &[], false)?;
        Ok(Self(text.to_string()))
    }
}

impl TryFrom<String> for PackageName {
    type Error = IdentError;

    fn try_from(text: String) -> Result<Self, IdentError> {
        text.parse()
    }
}

impl From<PackageName> for String {
    fn from(name: PackageName) -> String {
        name.0
    }
}

impl fmt::Display for PackageName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The Hyprnux repositories a user machine reads, signed with our keys:
/// the editions' and `hyprnux-testing`, where our packages are published
/// until v1. The one list the store's code shares (the headless list, the
/// AppStream fetch); the helper's `HYPRNUX` group in
/// `data/helper/protected-packages.json` is a runtime file a test ties to
/// it.
pub const HYPRNUX_REPOS: &[&str] = &[
    "hyprnux-core",
    "hyprnux-pro",
    "hyprnux-enterprise",
    "hyprnux-testing",
];

/// A repository (sync database) name.
///
/// pacman's own constraints: libalpm refuses an empty name, a name with a
/// `/` and the name `local` (`alpm_register_syncdb`, `lib/libalpm/db.c`),
/// and `pacman.conf` reserves the section `options`
/// (`src/pacman/conf.c`). The name is also a file name (`<repo>.db`), so
/// this type keeps to `[A-Za-z0-9._-]`, refuses a leading `-` (option
/// lookalike) or `.` (hidden file, `..`), and caps the length at
/// [`REPO_NAME_MAX`].
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct RepoName(String);

impl RepoName {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for RepoName {
    type Err = IdentError;

    fn from_str(text: &str) -> Result<Self, IdentError> {
        if text.is_empty() {
            return Err(IdentError::Empty);
        }
        if text.len() > REPO_NAME_MAX {
            return Err(IdentError::TooLong { max: REPO_NAME_MAX });
        }
        if let Some(first) = text.chars().next().filter(|c| matches!(c, '-' | '.')) {
            return Err(IdentError::BadStart(first));
        }
        if let Some(bad) = text
            .chars()
            .find(|c| !(c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')))
        {
            return Err(IdentError::BadChar(bad));
        }
        for reserved in ["local", "options"] {
            if text == reserved {
                return Err(IdentError::Reserved(reserved));
            }
        }
        Ok(Self(text.to_string()))
    }
}

impl TryFrom<String> for RepoName {
    type Error = IdentError;

    fn try_from(text: String) -> Result<Self, IdentError> {
        text.parse()
    }
}

impl From<RepoName> for String {
    fn from(name: RepoName) -> String {
        name.0
    }
}

impl fmt::Display for RepoName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A package group, as a `%GROUPS%` line of a database names it.
///
/// libalpm takes any text, and a group is only ever matched against the
/// patterns of `IgnoreGroup`; it never reaches an argv or a path. The type
/// still keeps what a database says to something a person could type:
/// printable ASCII with no space, at most [`GROUP_NAME_MAX`] bytes.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct GroupName(String);

impl GroupName {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for GroupName {
    type Err = IdentError;

    fn from_str(text: &str) -> Result<Self, IdentError> {
        if text.is_empty() {
            return Err(IdentError::Empty);
        }
        if text.len() > GROUP_NAME_MAX {
            return Err(IdentError::TooLong {
                max: GROUP_NAME_MAX,
            });
        }
        match text.chars().find(|c| !c.is_ascii_graphic()) {
            Some(bad) => Err(IdentError::BadChar(bad)),
            None => Ok(Self(text.to_string())),
        }
    }
}

impl fmt::Display for GroupName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The id of one root transaction: the name of its folder under
/// `/run/hyprnux-store/`. The root helper picks it itself (the app never
/// supplies one); this type is how the id is checked wherever it is read
/// back, so it can neither leave that folder nor read as an option.
///
/// Lowercase hexadecimal only (`[0-9a-f]`), [`TRANSACTION_ID_MIN`] to
/// [`TRANSACTION_ID_MAX`] bytes: no `.`, `..`, `/`, `-`, NUL, upper case or
/// non-ASCII character can be in one.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct TransactionId(String);

impl TransactionId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for TransactionId {
    type Err = IdentError;

    fn from_str(text: &str) -> Result<Self, IdentError> {
        if text.is_empty() {
            return Err(IdentError::Empty);
        }
        if text.len() > TRANSACTION_ID_MAX {
            return Err(IdentError::TooLong {
                max: TRANSACTION_ID_MAX,
            });
        }
        if let Some(bad) = text.chars().find(|c| !matches!(c, '0'..='9' | 'a'..='f')) {
            return Err(IdentError::BadChar(bad));
        }
        if text.len() < TRANSACTION_ID_MIN {
            return Err(IdentError::TooShort {
                min: TRANSACTION_ID_MIN,
            });
        }
        Ok(Self(text.to_string()))
    }
}

impl TryFrom<String> for TransactionId {
    type Error = IdentError;

    fn try_from(text: String) -> Result<Self, IdentError> {
        text.parse()
    }
}

impl From<TransactionId> for String {
    fn from(id: TransactionId) -> String {
        id.0
    }
}

impl fmt::Display for TransactionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The id of one action the store runs (a click on Install, Update, Remove),
/// from its first click to the record it leaves in the state folder. It
/// names that record's files, so it is checked wherever it is read back,
/// and it is the store's own: a [`TransactionId`] (the root helper's, which
/// names a folder under `/run`) is never an action id, nor the reverse.
///
/// Lowercase hexadecimal only (`[0-9a-f]`), exactly [`ACTION_ID_LEN`] bytes:
/// no `.`, `..`, `/`, `-`, NUL, upper case or non-ASCII character can be in
/// one, so it cannot leave its folder or read as an option.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ActionId(String);

impl ActionId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for ActionId {
    type Err = IdentError;

    fn from_str(text: &str) -> Result<Self, IdentError> {
        if text.is_empty() {
            return Err(IdentError::Empty);
        }
        if text.len() > ACTION_ID_LEN {
            return Err(IdentError::TooLong { max: ACTION_ID_LEN });
        }
        if let Some(bad) = text.chars().find(|c| !matches!(c, '0'..='9' | 'a'..='f')) {
            return Err(IdentError::BadChar(bad));
        }
        if text.len() < ACTION_ID_LEN {
            return Err(IdentError::TooShort { min: ACTION_ID_LEN });
        }
        Ok(Self(text.to_string()))
    }
}

impl TryFrom<String> for ActionId {
    type Error = IdentError;

    fn try_from(text: String) -> Result<Self, IdentError> {
        text.parse()
    }
}

impl From<ActionId> for String {
    fn from(id: ActionId) -> String {
        id.0
    }
}

impl fmt::Display for ActionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The `%FILENAME%` of a package, as a file name in one folder: the only
/// way such a name reaches a path the root helper opens, or the `-U` argv.
///
/// ASCII letters, digits and `+ _ . @ : -` only (a package name's
/// characters, and the `:` of an epoch), so no `/`, NUL, space or control
/// character; not starting with `-` (an option) or `.` (hidden, `..`); at
/// most [`PACKAGE_FILE_NAME_MAX`] bytes; ending with one of
/// [`PACKAGE_FILE_SUFFIXES`] after at least one character.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct PackageFileName(String);

impl PackageFileName {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for PackageFileName {
    type Err = IdentError;

    fn from_str(text: &str) -> Result<Self, IdentError> {
        plain_file_name(text, PACKAGE_FILE_NAME_MAX, &[':'], false)?;
        let ends_well = PACKAGE_FILE_SUFFIXES
            .iter()
            .any(|suffix| text.len() > suffix.len() && text.ends_with(suffix));
        if !ends_well {
            return Err(IdentError::NotAPackageFile);
        }
        Ok(Self(text.to_string()))
    }
}

impl TryFrom<String> for PackageFileName {
    type Error = IdentError;

    fn try_from(text: String) -> Result<Self, IdentError> {
        text.parse()
    }
}

impl From<PackageFileName> for String {
    fn from(name: PackageFileName) -> String {
        name.0
    }
}

impl fmt::Display for PackageFileName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The rule every plain name here shares, a name that is one component of
/// one folder: not empty, at most `max` bytes, ASCII letters, digits and
/// `. _ + @ -` plus the `extra` characters, never starting with `-` (an
/// option lookalike), so never a path. A leading `.` is refused as a start
/// (hidden, `..`) unless `dot_start`, which then refuses only `.` and `..`
/// themselves. The checks run in that order, so the error is the first rule
/// broken.
fn plain_file_name(
    text: &str,
    max: usize,
    extra: &[char],
    dot_start: bool,
) -> Result<(), IdentError> {
    if text.is_empty() {
        return Err(IdentError::Empty);
    }
    if text.len() > max {
        return Err(IdentError::TooLong { max });
    }
    let refused_start: &[char] = if dot_start { &['-'] } else { &['-', '.'] };
    if let Some(first) = text.chars().next().filter(|c| refused_start.contains(c)) {
        return Err(IdentError::BadStart(first));
    }
    find_bad(text, |c| {
        c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '@' | '-') || extra.contains(&c)
    })?;
    match text {
        "." => Err(IdentError::Reserved(".")),
        ".." => Err(IdentError::Reserved("..")),
        _ => Ok(()),
    }
}

/// One file of a recipe's snapshot (the rule of
/// `docs/privileged-helper.md` 9.2): a plain file name in one folder, ASCII
/// `[A-Za-z0-9._+@-]`, 1 to [`RECIPE_FILE_NAME_MAX`] bytes, not starting with
/// `-` (an option lookalike), not `.` or `..`, so never a path. A recipe
/// with a subfolder is refused in v1.
// The AUR recipe layer is its only user until the build verb exists.
#[cfg_attr(not(test), allow(dead_code))]
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct RecipeFileName(String);

#[cfg_attr(not(test), allow(dead_code))]
impl RecipeFileName {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for RecipeFileName {
    type Err = IdentError;

    fn from_str(text: &str) -> Result<Self, IdentError> {
        plain_file_name(text, RECIPE_FILE_NAME_MAX, &[], true)?;
        Ok(Self(text.to_string()))
    }
}

impl TryFrom<String> for RecipeFileName {
    type Error = IdentError;

    fn try_from(text: String) -> Result<Self, IdentError> {
        text.parse()
    }
}

impl From<RecipeFileName> for String {
    fn from(name: RecipeFileName) -> String {
        name.0
    }
}

impl fmt::Display for RecipeFileName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The name makepkg saves a source under (its `name::`, a download URL's
/// last segment, a git source's folder), in `SRCDEST` and linked into
/// `srcdir`: a [`RecipeFileName`] that does not start with `.` either, so
/// never hidden, never `.`/`..`, never an option, never a path. It is one
/// plain path component, so [`Self::path_in`] is always a direct child of
/// the folder it is given.
#[cfg_attr(not(test), allow(dead_code))]
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct SourceFileName(String);

#[cfg_attr(not(test), allow(dead_code))]
impl SourceFileName {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Where this source lands in `dir` (`SRCDEST`): `dir/<name>`, one
    /// level down, whatever the name.
    pub fn path_in(&self, dir: &Path) -> PathBuf {
        dir.join(&self.0)
    }

    /// The same name as a file of the recipe (every source name is one).
    pub fn as_recipe_file(&self) -> RecipeFileName {
        RecipeFileName(self.0.clone())
    }
}

impl FromStr for SourceFileName {
    type Err = IdentError;

    fn from_str(text: &str) -> Result<Self, IdentError> {
        let name: RecipeFileName = text.parse()?;
        if name.0.starts_with('.') {
            return Err(IdentError::BadStart('.'));
        }
        Ok(Self(name.0))
    }
}

impl TryFrom<String> for SourceFileName {
    type Error = IdentError;

    fn try_from(text: String) -> Result<Self, IdentError> {
        text.parse()
    }
}

impl From<SourceFileName> for String {
    fn from(name: SourceFileName) -> String {
        name.0
    }
}

impl fmt::Display for SourceFileName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The `pkgbase` of an AUR recipe: the name its package base is cloned and
/// built under, a [`PackageName`] but a type of its own, so a base can never
/// stand where one of a split recipe's package names is meant, nor the
/// other way round.
///
/// **Two ways in.** Every text from outside (the app's request, a recipe's
/// `.SRCINFO`, the checker's answer) comes in through [`FromStr`] or serde,
/// which hold it to aurweb's package-base rule (`[a-z0-9][a-z0-9.+_-]*`): the
/// untrusted edge. [`AurBase::new`] takes a [`PackageName`] the store already
/// holds and is infallible: trusted internal construction only, never fed a
/// text it has not checked itself.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct AurBase(PackageName);

/// aurweb's rule for a package base (`aurweb/git/update.py`, `pkgbase`
/// checked with `re.match(r"^[a-z0-9][a-z0-9\.+_-]*$", ...)`) on `text`:
/// lowercase ASCII letters and digits first, then those and `.`, `+`, `_`,
/// `-`; then [`PackageName`]'s own rule (its length cap included).
fn aur_base_name(text: &str) -> Result<PackageName, IdentError> {
    let mut chars = text.chars();
    let first = chars.next().ok_or(IdentError::Empty)?;
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return Err(IdentError::BadStart(first));
    }
    if let Some(bad) =
        chars.find(|c| !(c.is_ascii_lowercase() || c.is_ascii_digit() || ".+_-".contains(*c)))
    {
        return Err(IdentError::BadChar(bad));
    }
    text.parse()
}

impl AurBase {
    /// Trusted internal construction from a name the store already holds:
    /// never from a text of the app, a recipe or the checker (those go
    /// through [`FromStr`]).
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn new(name: PackageName) -> Self {
        Self(name)
    }

    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }

    /// The base's name as a package name (a lookup key, never an argv).
    pub fn as_package_name(&self) -> &PackageName {
        &self.0
    }
}

impl FromStr for AurBase {
    type Err = IdentError;

    /// The untrusted edge: aurweb's rule and [`PackageName`]'s.
    fn from_str(text: &str) -> Result<Self, IdentError> {
        aur_base_name(text).map(Self)
    }
}

impl TryFrom<String> for AurBase {
    type Error = IdentError;

    fn try_from(text: String) -> Result<Self, IdentError> {
        text.parse()
    }
}

impl From<AurBase> for String {
    fn from(base: AurBase) -> String {
        base.0.into()
    }
}

impl fmt::Display for AurBase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// A package pinned to the repository it must come from, shown and parsed
/// as `repo/name`. Installs name this, never a bare name, so a third-party
/// repository listed above `extra` cannot substitute its own package.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct RepoPkg {
    repo: RepoName,
    name: PackageName,
}

impl RepoPkg {
    pub fn new(repo: RepoName, name: PackageName) -> Self {
        Self { repo, name }
    }

    pub fn repo(&self) -> &RepoName {
        &self.repo
    }

    pub fn name(&self) -> &PackageName {
        &self.name
    }
}

impl FromStr for RepoPkg {
    type Err = IdentError;

    fn from_str(text: &str) -> Result<Self, IdentError> {
        // The first `/` splits: a second one lands in the name, which
        // refuses it.
        let (repo, name) = text.split_once('/').ok_or(IdentError::MissingSlash)?;
        Ok(Self {
            repo: repo.parse()?,
            name: name.parse()?,
        })
    }
}

impl TryFrom<String> for RepoPkg {
    type Error = IdentError;

    fn try_from(text: String) -> Result<Self, IdentError> {
        text.parse()
    }
}

impl From<RepoPkg> for String {
    fn from(pkg: RepoPkg) -> String {
        pkg.to_string()
    }
}

impl fmt::Display for RepoPkg {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.repo, self.name)
    }
}

/// A software source the store can use: one per backend module.
///
/// A closed set, not a validated string: a source only exists with the
/// backend code behind it, so an id without one has nothing to name. The
/// spellings are the ones `store.json` uses (`sources.order`), and serde
/// reads only those (exact case, no spaces). A list of them is read one
/// entry at a time, skipping an id this build does not know, never as a
/// whole `Vec<SourceId>` that one unknown entry would fail.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SourceId {
    Pacman,
    Aur,
    Flatpak,
    Snap,
    #[serde(rename = "appimage")]
    AppImage,
    Apt,
}

impl SourceId {
    /// Every source, in the default `sources.order` (apt, a stub, last).
    pub const ALL: [SourceId; 6] = [
        Self::Pacman,
        Self::Flatpak,
        Self::AppImage,
        Self::Snap,
        Self::Aur,
        Self::Apt,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pacman => "pacman",
            Self::Aur => "aur",
            Self::Flatpak => "flatpak",
            Self::Snap => "snap",
            Self::AppImage => "appimage",
            Self::Apt => "apt",
        }
    }
}

impl FromStr for SourceId {
    type Err = IdentError;

    fn from_str(text: &str) -> Result<Self, IdentError> {
        Self::ALL
            .into_iter()
            .find(|source| source.as_str() == text)
            .ok_or(IdentError::Unknown)
    }
}

impl fmt::Display for SourceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// An AppStream component id (`org.mozilla.firefox`, `vlc.desktop`): what
/// merges one app across sources and what `hyprnux-store://app/<id>` names.
///
/// AppStream's rule (reverse DNS, `[A-Za-z0-9._-]`) without its
/// recommendations, since catalogs carry older ids that break them (a part
/// starting with a digit, a `.desktop` suffix): ASCII letters, digits and
/// `_ . -` only; at least two dot-separated parts, none empty (no `..`); not
/// starting with `-` or `.` and not ending with `.`; at most
/// [`APP_ID_MAX`] bytes. An id is never put on an argv: Flatpak calls take a
/// Flatpak ref of their own.
///
/// In a list (a catalog, an editorial collection), an older id that breaks
/// the rule (a single part, a character outside the set) never fails the
/// whole list: it is counted and skipped ([`AppId::parse_each`]), so read a
/// list one entry at a time, never as a whole `Vec<AppId>`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct AppId(String);

impl AppId {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The valid ids of `raw`, in order, and how many were skipped.
    pub fn parse_each<S: AsRef<str>>(raw: impl IntoIterator<Item = S>) -> (Vec<Self>, usize) {
        let mut skipped = 0;
        let ids = raw
            .into_iter()
            .filter_map(|text| {
                let id = text.as_ref().parse().ok();
                skipped += usize::from(id.is_none());
                id
            })
            .collect();
        (ids, skipped)
    }
}

impl FromStr for AppId {
    type Err = IdentError;

    fn from_str(text: &str) -> Result<Self, IdentError> {
        if text.is_empty() {
            return Err(IdentError::Empty);
        }
        if text.len() > APP_ID_MAX {
            return Err(IdentError::TooLong { max: APP_ID_MAX });
        }
        if let Some(first) = text.chars().next().filter(|c| matches!(c, '-' | '.')) {
            return Err(IdentError::BadStart(first));
        }
        if let Some(bad) = text
            .chars()
            .find(|c| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-')))
        {
            return Err(IdentError::BadChar(bad));
        }
        if text.ends_with('.') {
            return Err(IdentError::BadEnd('.'));
        }
        if text.contains("..") {
            return Err(IdentError::EmptyPart);
        }
        if !text.contains('.') {
            return Err(IdentError::TooFewParts { min: 2 });
        }
        Ok(Self(text.to_string()))
    }
}

impl TryFrom<String> for AppId {
    type Error = IdentError;

    fn try_from(text: String) -> Result<Self, IdentError> {
        text.parse()
    }
}

impl From<AppId> for String {
    fn from(id: AppId) -> String {
        id.0
    }
}

impl fmt::Display for AppId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Longest [`RemoteName`]: a remote is a section of a config file and a
/// folder name, kept well under the file name limit.
pub const REMOTE_NAME_MAX: usize = 128;

/// Longest id in a [`FlatpakRef`], Flatpak's own limit.
pub const FLATPAK_ID_MAX: usize = 255;

/// Shortest and longest [`SnapName`], snapd's limits.
pub const SNAP_NAME_MIN: usize = 2;
pub const SNAP_NAME_MAX: usize = 40;

/// Longest [`AppImageName`], with room under the file name limit for a
/// temporary name beside it.
pub const APPIMAGE_NAME_MAX: usize = 200;

/// The ending every [`AppImageName`] has.
pub const APPIMAGE_SUFFIX: &str = ".AppImage";

/// `text` is not empty, at most `max` bytes, and does not start with `-` (an
/// option) or `.` (hidden, `..`): the checks every plain name here shares.
fn plain_start(text: &str, max: usize) -> Result<(), IdentError> {
    if text.is_empty() {
        return Err(IdentError::Empty);
    }
    if text.len() > max {
        return Err(IdentError::TooLong { max });
    }
    match text.chars().next().filter(|c| matches!(c, '-' | '.')) {
        Some(first) => Err(IdentError::BadStart(first)),
        None => Ok(()),
    }
}

/// The first character of `text` that `allowed` refuses.
fn find_bad(text: &str, allowed: impl Fn(char) -> bool) -> Result<(), IdentError> {
    match text.chars().find(|&c| !allowed(c)) {
        Some(bad) => Err(IdentError::BadChar(bad)),
        None => Ok(()),
    }
}

/// Implements `TryFrom<String>`, `From<Self> for String` and `Display` for a
/// validated name whose `FromStr` and `as_str` exist.
macro_rules! name_conversions {
    ($name:ident) => {
        impl TryFrom<String> for $name {
            type Error = IdentError;

            fn try_from(text: String) -> Result<Self, IdentError> {
                text.parse()
            }
        }

        impl From<$name> for String {
            fn from(name: $name) -> String {
                name.to_string()
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.as_str())
            }
        }
    };
}

/// A Flatpak remote name (`flathub`), as ostree validates it: ASCII
/// letters, digits and `_ . -`, not starting with `-` or `.`, at most
/// [`REMOTE_NAME_MAX`] bytes.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct RemoteName(String);

impl RemoteName {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for RemoteName {
    type Err = IdentError;

    fn from_str(text: &str) -> Result<Self, IdentError> {
        plain_start(text, REMOTE_NAME_MAX)?;
        find_bad(text, |c| {
            c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-')
        })?;
        Ok(Self(text.to_string()))
    }
}

name_conversions!(RemoteName);

/// Which Flatpak installation holds a ref: the person's own (`--user`) or
/// the system one, everyone's (`--system`, where an administrator's
/// installs go by default). A closed set; serde reads only
/// these spellings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FlatpakInstallation {
    User,
    System,
}

/// What a [`FlatpakRef`] names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum FlatpakKind {
    App,
    Runtime,
}

/// A Flatpak ref, `app/<id>/<arch>/<branch>` (`app/org.mozilla.firefox/
/// x86_64/stable`), as Flatpak validates its parts: the id has at least
/// three dot-separated elements of `[A-Za-z0-9_-]`, none empty or starting
/// with a digit, `-` only in the last, at most [`FLATPAK_ID_MAX`] bytes; the
/// arch is `[A-Za-z0-9_]`; the branch is `[A-Za-z0-9_.-]` and starts with
/// neither `-` nor `.`. The branch is part of the identity: `stable` and
/// `beta` of one app are two refs.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct FlatpakRef {
    text: String,
    kind: FlatpakKind,
}

impl FlatpakRef {
    pub fn as_str(&self) -> &str {
        &self.text
    }

    pub fn kind(&self) -> FlatpakKind {
        self.kind
    }

    fn part(&self, index: usize) -> &str {
        self.text.split('/').nth(index).unwrap_or_default()
    }

    pub fn id(&self) -> &str {
        self.part(1)
    }

    pub fn arch(&self) -> &str {
        self.part(2)
    }

    pub fn branch(&self) -> &str {
        self.part(3)
    }
}

impl FromStr for FlatpakRef {
    type Err = IdentError;

    fn from_str(text: &str) -> Result<Self, IdentError> {
        let parts: Vec<&str> = text.split('/').collect();
        let [kind, id, arch, branch] = parts[..] else {
            return Err(IdentError::TooFewParts { min: 4 });
        };
        let kind = match kind {
            "app" => FlatpakKind::App,
            "runtime" => FlatpakKind::Runtime,
            _ => return Err(IdentError::Unknown),
        };
        // The id.
        plain_start(id, FLATPAK_ID_MAX)?;
        let elements: Vec<&str> = id.split('.').collect();
        if elements.iter().any(|element| element.is_empty()) {
            return Err(IdentError::EmptyPart);
        }
        if elements.len() < 3 {
            return Err(IdentError::TooFewParts { min: 3 });
        }
        for (index, element) in elements.iter().enumerate() {
            let last = index + 1 == elements.len();
            find_bad(element, |c| {
                c.is_ascii_alphanumeric() || c == '_' || (last && c == '-')
            })?;
            if let Some(digit) = element.chars().next().filter(char::is_ascii_digit) {
                return Err(IdentError::BadStart(digit));
            }
        }
        // The arch and the branch.
        if arch.is_empty() || branch.is_empty() {
            return Err(IdentError::EmptyPart);
        }
        find_bad(arch, |c| c.is_ascii_alphanumeric() || c == '_')?;
        plain_start(branch, FLATPAK_ID_MAX)?;
        find_bad(branch, |c| {
            c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-')
        })?;
        Ok(Self {
            text: text.to_string(),
            kind,
        })
    }
}

name_conversions!(FlatpakRef);

/// Longest [`DesktopFileName`], suffix included.
pub const DESKTOP_FILE_NAME_MAX: usize = 128;

/// The ending of a [`DesktopFileName`].
pub const DESKTOP_FILE_SUFFIX: &str = ".desktop";

/// The name of one launcher file of the applications folder
/// (`firefox.desktop`): one plain file name, ASCII `[A-Za-z0-9._+@-]`, not
/// starting with `-` (an option lookalike) or `.` (hidden, `..`), ending in
/// [`DESKTOP_FILE_SUFFIX`] after at least one character, at most
/// [`DESKTOP_FILE_NAME_MAX`] bytes. It never holds a `/`, so it can only name
/// a file directly in `/usr/share/applications`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DesktopFileName(String);

impl DesktopFileName {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for DesktopFileName {
    type Err = IdentError;

    fn from_str(text: &str) -> Result<Self, IdentError> {
        plain_file_name(text, DESKTOP_FILE_NAME_MAX, &[], false)?;
        match text.strip_suffix(DESKTOP_FILE_SUFFIX) {
            Some(stem) if !stem.is_empty() => Ok(Self(text.to_string())),
            _ => Err(IdentError::Unknown),
        }
    }
}

impl fmt::Display for DesktopFileName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A snap name (`firefox`), as snapd validates it: lowercase ASCII letters,
/// digits and `-`, at least one letter, no `-` at either end or twice in a
/// row, [`SNAP_NAME_MIN`] to [`SNAP_NAME_MAX`] bytes.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct SnapName(String);

impl SnapName {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for SnapName {
    type Err = IdentError;

    fn from_str(text: &str) -> Result<Self, IdentError> {
        plain_start(text, SNAP_NAME_MAX)?;
        if text.len() < SNAP_NAME_MIN {
            return Err(IdentError::TooShort { min: SNAP_NAME_MIN });
        }
        find_bad(text, |c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'
        })?;
        if text.ends_with('-') {
            return Err(IdentError::BadEnd('-'));
        }
        if text.contains("--") {
            return Err(IdentError::EmptyPart);
        }
        if !text.chars().any(|c| c.is_ascii_lowercase()) {
            return Err(IdentError::NoLetter);
        }
        Ok(Self(text.to_string()))
    }
}

name_conversions!(SnapName);

/// The file name of an AppImage in the store's folder (`~/Applications`),
/// which is also its key: the app's sanitized name with no version and no
/// architecture, then [`APPIMAGE_SUFFIX`] (`Foo.AppImage`), and `-2`, `-3`…
/// before the suffix when the name is taken (`Foo-2.AppImage`).
///
/// The store gives the name once, when it moves the file in, and records it
/// in `~/.local/share/hyprnux-store/appimages.json` with where the file came
/// from. The dropped file's own name (`Foo-1.2.3-x86_64.AppImage`) is never
/// the key, so an update that changes the version keeps the same key. A file
/// renamed by hand outside the store no longer matches its record and counts
/// as absent.
///
/// The rule: hyphen-separated words of ASCII letters, digits, `+` and `_`, not
/// starting with `-`, no `.` before the suffix, at most [`APPIMAGE_NAME_MAX`]
/// bytes, so no `/` and it never leaves that folder. A last word of digits is
/// the counter and is 2 or more without a leading zero. Shapes that read as a
/// version or an architecture are refused: a word from [`APPIMAGE_ARCH_WORDS`],
/// or a word of digits after the first one (`Foo-12-3`). A dotless version
/// such as `Foo-v2` still passes: the naming function is what drops the
/// version, the type only refuses the shapes it can tell apart.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct AppImageName(String);

/// Architecture words AppImage builders put in file names, refused as a word
/// of an [`AppImageName`] in any case.
pub const APPIMAGE_ARCH_WORDS: &[&str] = &[
    "x86_64", "x86", "amd64", "i386", "i686", "aarch64", "arm64", "armhf", "armv7l",
];

impl AppImageName {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for AppImageName {
    type Err = IdentError;

    fn from_str(text: &str) -> Result<Self, IdentError> {
        plain_start(text, APPIMAGE_NAME_MAX)?;
        let stem = text
            .strip_suffix(APPIMAGE_SUFFIX)
            .filter(|stem| !stem.is_empty())
            .ok_or(IdentError::NotAPackageFile)?;
        find_bad(stem, |c| {
            c.is_ascii_alphanumeric() || matches!(c, '+' | '_' | '-')
        })?;
        if stem.ends_with('-') {
            return Err(IdentError::BadEnd('-'));
        }
        if stem.contains("--") {
            return Err(IdentError::EmptyPart);
        }
        let digits = |word: &str| word.bytes().all(|b| b.is_ascii_digit());
        let mut words: Vec<&str> = stem.split('-').collect();
        if words.len() > 1 && words.last().is_some_and(|last| digits(last)) {
            let counter = words.pop().unwrap_or_default();
            if counter.starts_with('0') || counter == "1" {
                return Err(IdentError::BadCounter);
            }
        }
        for (index, word) in words.iter().enumerate() {
            let arch = APPIMAGE_ARCH_WORDS
                .iter()
                .any(|arch| arch.eq_ignore_ascii_case(word));
            if arch || (index > 0 && digits(word)) {
                return Err(IdentError::Versioned);
            }
        }
        Ok(Self(text.to_string()))
    }
}

name_conversions!(AppImageName);

// The AUR build's names (`docs/privileged-helper.md` section 9): what the
// `aur.1` protocol and the recipe layer share. The root helper compiles them
// too, so each value it reads from the app or from the checker is parsed by
// these rules again.

/// Not that many lowercase hex digits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("not {digits} lowercase hex digits")]
pub struct HexError {
    pub digits: usize,
}

/// A sha256 digest, read from and written as 64 lowercase hex digits: a
/// recipe file's, a built package's, an install script's.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Sha256Hex([u8; 32]);

impl Sha256Hex {
    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    pub fn to_hex(self) -> String {
        crate::hex::hex(&self.0)
    }
}

impl FromStr for Sha256Hex {
    type Err = HexError;

    fn from_str(text: &str) -> Result<Self, HexError> {
        let mut bytes = [0u8; 32];
        if crate::hex::fill_lower_hex(text, &mut bytes) {
            Ok(Self(bytes))
        } else {
            Err(HexError { digits: 64 })
        }
    }
}

impl TryFrom<String> for Sha256Hex {
    type Error = HexError;

    fn try_from(text: String) -> Result<Self, HexError> {
        text.parse()
    }
}

impl From<Sha256Hex> for String {
    fn from(sum: Sha256Hex) -> String {
        sum.to_hex()
    }
}

impl fmt::Debug for Sha256Hex {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Sha256Hex({})", self.to_hex())
    }
}

impl fmt::Display for Sha256Hex {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_hex())
    }
}

/// The sums that pin a download (section 9.4), as the protocol names
/// them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceSumAlgo {
    Sha256,
    Sha512,
    B2,
}

/// A download's pinning sum, `{"algo":"sha256","hex":"…"}`: sha256 (64
/// lowercase hex digits), sha512 or b2 (128 each). The weak sums and `SKIP`
/// never pin a source, so they have no value here.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "SourceSumRecord", into = "SourceSumRecord")]
pub enum SourceSum {
    Sha256([u8; 32]),
    Sha512([u8; 64]),
    B2([u8; 64]),
}

impl SourceSum {
    /// `hex` read as a sum of `algo`.
    pub fn parse(algo: SourceSumAlgo, hex: &str) -> Result<Self, HexError> {
        fn fill<const N: usize>(hex: &str) -> Result<[u8; N], HexError> {
            let mut bytes = [0u8; N];
            if crate::hex::fill_lower_hex(hex, &mut bytes) {
                Ok(bytes)
            } else {
                Err(HexError { digits: 2 * N })
            }
        }
        Ok(match algo {
            SourceSumAlgo::Sha256 => Self::Sha256(fill(hex)?),
            SourceSumAlgo::Sha512 => Self::Sha512(fill(hex)?),
            SourceSumAlgo::B2 => Self::B2(fill(hex)?),
        })
    }

    pub fn algo(&self) -> SourceSumAlgo {
        match self {
            Self::Sha256(_) => SourceSumAlgo::Sha256,
            Self::Sha512(_) => SourceSumAlgo::Sha512,
            Self::B2(_) => SourceSumAlgo::B2,
        }
    }

    pub fn as_bytes(&self) -> &[u8] {
        match self {
            Self::Sha256(bytes) => bytes,
            Self::Sha512(bytes) | Self::B2(bytes) => bytes,
        }
    }
}

impl fmt::Debug for SourceSum {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}({})", self.algo(), crate::hex::hex(self.as_bytes()))
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SourceSumRecord {
    algo: SourceSumAlgo,
    hex: String,
}

impl TryFrom<SourceSumRecord> for SourceSum {
    type Error = HexError;

    fn try_from(record: SourceSumRecord) -> Result<Self, HexError> {
        Self::parse(record.algo, &record.hex)
    }
}

impl From<SourceSum> for SourceSumRecord {
    fn from(sum: SourceSum) -> Self {
        Self {
            algo: sum.algo(),
            hex: crate::hex::hex(sum.as_bytes()),
        }
    }
}

/// A full git object name: 20 bytes (SHA-1, 40 hex digits) or 32 bytes
/// (SHA-256, 64 hex digits), read from and written as lowercase hex, never
/// abbreviated.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum GitObjectId {
    Sha1([u8; 20]),
    Sha256([u8; 32]),
}

impl GitObjectId {
    pub fn as_bytes(&self) -> &[u8] {
        match self {
            Self::Sha1(bytes) => bytes,
            Self::Sha256(bytes) => bytes,
        }
    }

    pub fn to_hex(self) -> String {
        crate::hex::hex(self.as_bytes())
    }

    /// Both from repositories of one object format.
    pub fn same_format(&self, other: &Self) -> bool {
        matches!(
            (self, other),
            (Self::Sha1(_), Self::Sha1(_)) | (Self::Sha256(_), Self::Sha256(_))
        )
    }
}

impl fmt::Debug for GitObjectId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_hex())
    }
}

impl fmt::Display for GitObjectId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_hex())
    }
}

/// Not 40 or 64 lowercase hex digits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("not 40 or 64 lowercase hex digits")]
pub struct GitObjectIdError;

impl FromStr for GitObjectId {
    type Err = GitObjectIdError;

    fn from_str(text: &str) -> Result<Self, GitObjectIdError> {
        let mut sha1 = [0u8; 20];
        let mut sha256 = [0u8; 32];
        if crate::hex::fill_lower_hex(text, &mut sha1) {
            Ok(Self::Sha1(sha1))
        } else if crate::hex::fill_lower_hex(text, &mut sha256) {
            Ok(Self::Sha256(sha256))
        } else {
            Err(GitObjectIdError)
        }
    }
}

impl TryFrom<String> for GitObjectId {
    type Error = GitObjectIdError;

    fn try_from(text: String) -> Result<Self, GitObjectIdError> {
        text.parse()
    }
}

impl From<GitObjectId> for String {
    fn from(id: GitObjectId) -> String {
        id.to_hex()
    }
}

/// A commit, as pinned.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct CommitId(GitObjectId);

/// The tree of a pinned commit: what the build gets, whatever the history.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct TreeHash(GitObjectId);

macro_rules! object_newtype {
    ($name:ident) => {
        impl $name {
            pub fn id(&self) -> GitObjectId {
                self.0
            }
        }

        impl From<GitObjectId> for $name {
            fn from(id: GitObjectId) -> Self {
                Self(id)
            }
        }

        impl FromStr for $name {
            type Err = GitObjectIdError;

            fn from_str(text: &str) -> Result<Self, GitObjectIdError> {
                text.parse().map(Self)
            }
        }

        impl TryFrom<String> for $name {
            type Error = GitObjectIdError;

            fn try_from(text: String) -> Result<Self, GitObjectIdError> {
                text.parse()
            }
        }

        impl From<$name> for String {
            fn from(value: $name) -> String {
                value.0.to_hex()
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                fmt::Display::fmt(&self.0, f)
            }
        }
    };
}

object_newtype!(CommitId);
object_newtype!(TreeHash);

/// Longest tag or branch name.
pub const REF_NAME_MAX: usize = 255;

/// A tag or branch name from a git source's fragment: ASCII
/// `[A-Za-z0-9._/+-]`, 1 to [`REF_NAME_MAX`] bytes, not starting with `-`,
/// no `..`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct RefName(String);

impl RefName {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for RefName {
    type Err = IdentError;

    fn from_str(text: &str) -> Result<Self, IdentError> {
        if text.is_empty() {
            return Err(IdentError::Empty);
        }
        if text.len() > REF_NAME_MAX {
            return Err(IdentError::TooLong { max: REF_NAME_MAX });
        }
        if text.starts_with('-') {
            return Err(IdentError::BadStart('-'));
        }
        find_bad(text, |c| {
            c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '/' | '+' | '-')
        })?;
        if text.contains("..") {
            return Err(IdentError::EmptyPart);
        }
        Ok(Self(text.to_string()))
    }
}

name_conversions!(RefName);

/// What a git source's fragment asks for, `{"kind":"branch","value":"main"}`
/// on the wire (`{"kind":"default"}` for no fragment).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "value",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum GitRef {
    /// No fragment: the remote's default branch.
    Default,
    /// `#commit=` with the full object name (40 or 64 hex digits); an
    /// abbreviated one is refused, since only the full name pins.
    Commit(GitObjectId),
    Tag(RefName),
    Branch(RefName),
}

/// Longest `pkgver`, makepkg's lint having none.
pub const PKGVER_MAX: usize = 128;

/// A package version as makepkg's lints allow it, `[epoch:]pkgver-pkgrel`:
/// an epoch of 1 to 9 digits, a `pkgver` of 1 to [`PKGVER_MAX`] bytes of
/// `[A-Za-z0-9._+]`, a `pkgrel` of digits with at most one `.` between
/// digits (9 digits each side). Shown and compared, never an argv.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct PackageVersion(String);

impl PackageVersion {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for PackageVersion {
    type Err = IdentError;

    fn from_str(text: &str) -> Result<Self, IdentError> {
        let digits = |part: &str| {
            !part.is_empty() && part.len() <= 9 && part.bytes().all(|b| b.is_ascii_digit())
        };
        let (epoch, rest) = match text.split_once(':') {
            Some((epoch, rest)) => (Some(epoch), rest),
            None => (None, text),
        };
        if epoch.is_some_and(|epoch| !digits(epoch)) {
            return Err(IdentError::BadStart(text.chars().next().unwrap_or(':')));
        }
        let Some((pkgver, pkgrel)) = rest.rsplit_once('-') else {
            return Err(IdentError::TooFewParts { min: 2 });
        };
        if pkgver.is_empty() {
            return Err(IdentError::EmptyPart);
        }
        if pkgver.len() > PKGVER_MAX {
            return Err(IdentError::TooLong { max: PKGVER_MAX });
        }
        find_bad(pkgver, |c| {
            c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+')
        })?;
        let pkgrel_ok = match pkgrel.split_once('.') {
            Some((major, minor)) => digits(major) && digits(minor),
            None => digits(pkgrel),
        };
        if !pkgrel_ok {
            return Err(IdentError::BadEnd(text.chars().last().unwrap_or('-')));
        }
        Ok(Self(text.to_string()))
    }
}

name_conversions!(PackageVersion);

#[cfg(test)]
mod tests {
    use std::path::Component;

    use super::*;

    /// Names no identifier may ever accept.
    const HOSTILE: &[&str] = &[
        "",
        "-x",
        "--",
        "--help",
        "a b",
        " a",
        "a ",
        "a/b",
        "../x",
        "..",
        ".hidden",
        "a\nb",
        "a\n",
        "a\0b",
        "a\tb",
        "a;b",
        "a$b",
        "a`b`",
        "a'b",
        "a\"b",
        "a*",
        "a:b",
        "a=b",
        "caf\u{e9}",
        "\u{202e}abc",
        "ａｂｃ",
    ];

    #[test]
    fn group_names_are_printable_ascii_without_a_space() {
        for good in [
            "base-devel",
            "kde-applications",
            "lib32",
            "xorg-apps",
            "a*",
            "x:y",
        ] {
            assert_eq!(good.parse::<GroupName>().unwrap().as_str(), good);
        }
        assert!("g".repeat(GROUP_NAME_MAX).parse::<GroupName>().is_ok());
        assert_eq!("".parse::<GroupName>(), Err(IdentError::Empty));
        assert_eq!(
            "g".repeat(GROUP_NAME_MAX + 1).parse::<GroupName>(),
            Err(IdentError::TooLong {
                max: GROUP_NAME_MAX
            })
        );
        for bad in [
            "a b",
            " a",
            "a\n",
            "a\0b",
            "a\tb",
            "caf\u{e9}",
            "\u{202e}abc",
        ] {
            assert!(bad.parse::<GroupName>().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn action_ids_accept_table() {
        for good in [
            "0123456789abcdef0123456789abcdef",
            "deadbeefdeadbeefdeadbeefdeadbeef",
            "00000000000000000000000000000000",
            &"f".repeat(ACTION_ID_LEN),
        ] {
            let id = good.parse::<ActionId>().unwrap();
            assert_eq!(id.as_str(), good);
            assert_eq!(id.to_string(), good);
            // Through serde, the same parser: a record's field.
            let json = serde_json::to_string(&id).unwrap();
            assert_eq!(json, format!("\"{good}\""));
            assert_eq!(serde_json::from_str::<ActionId>(&json).unwrap(), id);
        }
    }

    #[test]
    fn action_ids_refuse_table() {
        assert_eq!("".parse::<ActionId>(), Err(IdentError::Empty));
        // One byte short and one over: the length is exact.
        assert_eq!(
            "a".repeat(ACTION_ID_LEN - 1).parse::<ActionId>(),
            Err(IdentError::TooShort { min: ACTION_ID_LEN })
        );
        assert_eq!(
            "a".repeat(ACTION_ID_LEN + 1).parse::<ActionId>(),
            Err(IdentError::TooLong { max: ACTION_ID_LEN })
        );
        assert_eq!(
            "0123456789ABCDEF0123456789abcdef".parse::<ActionId>(),
            Err(IdentError::BadChar('A'))
        );
        for bad in HOSTILE {
            assert!(bad.parse::<ActionId>().is_err(), "{bad:?}");
        }
        for bad in [
            "..",
            ".",
            "../0123456789abcdef0123456789abcd",
            "0123456789abcdef0123456789abcde/",
            "0123456789abcdef0123456789abcdef/x",
            "0123456789abcdef0123456789abcdef\0",
            "0123456789abcdef0123456789abcde-",
            "-0123456789abcdef0123456789abcde",
            "0123456789abcdef0123456789abcdef ",
            "0123456789abcdef0123456789abcdeg",
            "0123456789abcdef0123456789abcd\u{e9}",
            // Fullwidth digits are not ASCII digits.
            "\u{ff10}123456789abcdef0123456789abcde",
        ] {
            assert!(bad.parse::<ActionId>().is_err(), "{bad:?}");
        }
        // A bad id never deserializes, so a record naming one is refused.
        assert!(serde_json::from_str::<ActionId>("\"../etc\"").is_err());
        assert!(serde_json::from_str::<ActionId>("7").is_err());
    }

    #[test]
    fn transaction_ids_are_lowercase_hex_of_bounded_length() {
        for good in [
            "0123456789abcdef",
            "deadbeefdeadbeefdeadbeefdeadbeef",
            &"a".repeat(TRANSACTION_ID_MAX),
        ] {
            assert_eq!(good.parse::<TransactionId>().unwrap().as_str(), good);
        }
        assert_eq!("".parse::<TransactionId>(), Err(IdentError::Empty));
        assert_eq!(
            "abc".parse::<TransactionId>(),
            Err(IdentError::TooShort {
                min: TRANSACTION_ID_MIN
            })
        );
        assert_eq!(
            "a".repeat(TRANSACTION_ID_MAX + 1).parse::<TransactionId>(),
            Err(IdentError::TooLong {
                max: TRANSACTION_ID_MAX
            })
        );
        assert_eq!(
            "0123456789ABCDEF".parse::<TransactionId>(),
            Err(IdentError::BadChar('A'))
        );
        for bad in HOSTILE {
            assert!(bad.parse::<TransactionId>().is_err(), "{bad:?}");
        }
        for bad in [
            "..",
            ".",
            "../0123456789abcdef",
            "0123456789abcdef/x",
            "0123456789abcdef\0",
            "0123456789abcde-",
            "-0123456789abcdef",
            "0123456789abcdef ",
            "0123456789abcdeg",
        ] {
            assert!(bad.parse::<TransactionId>().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn package_file_names_accept_table() {
        for good in [
            "archlinux-keyring-20260909-1-any.pkg.tar.zst",
            "gnome-keyring-1:50.0-1-x86_64.pkg.tar.zst",
            "libc++-19.1.7-1-x86_64.pkg.tar.xz",
            "a.pkg.tar.zst",
            "x@2_y+z-1-any.pkg.tar.zst",
        ] {
            assert_eq!(good.parse::<PackageFileName>().unwrap().as_str(), good);
        }
        let edge = format!("{}.pkg.tar.zst", "a".repeat(PACKAGE_FILE_NAME_MAX - 12));
        assert!(edge.parse::<PackageFileName>().is_ok());
    }

    #[test]
    fn package_file_names_refuse_table() {
        for bad in HOSTILE {
            assert!(bad.parse::<PackageFileName>().is_err(), "{bad:?}");
        }
        for bad in [
            ".pkg.tar.zst",
            "-x.pkg.tar.zst",
            "..pkg.tar.zst",
            "../x.pkg.tar.zst",
            "/var/cache/pacman/pkg/x.pkg.tar.zst",
            "a/b.pkg.tar.zst",
            "a\0.pkg.tar.zst",
            "a b.pkg.tar.zst",
            "a.pkg.tar.zst\n",
            "a.pkg.tar.zst.sig",
            "a.pkg.tar.gz",
            "a.pkg.tar",
            "a.tar.zst",
            "a.pkg.tar.ZST",
            "caf\u{e9}.pkg.tar.zst",
        ] {
            assert!(bad.parse::<PackageFileName>().is_err(), "{bad:?}");
        }
        assert_eq!(
            "a.pkg.tar.gz".parse::<PackageFileName>(),
            Err(IdentError::NotAPackageFile)
        );
        assert_eq!(
            "a/b.pkg.tar.zst".parse::<PackageFileName>(),
            Err(IdentError::BadChar('/'))
        );
        assert_eq!(
            "-x.pkg.tar.zst".parse::<PackageFileName>(),
            Err(IdentError::BadStart('-'))
        );
        let long = format!("{}.pkg.tar.zst", "a".repeat(PACKAGE_FILE_NAME_MAX - 11));
        assert_eq!(
            long.parse::<PackageFileName>(),
            Err(IdentError::TooLong {
                max: PACKAGE_FILE_NAME_MAX
            })
        );
        assert!(serde_json::from_str::<PackageFileName>(r#""../x.pkg.tar.zst""#).is_err());
        let ok: PackageFileName = serde_json::from_str(r#""a.pkg.tar.zst""#).unwrap();
        assert_eq!(serde_json::to_string(&ok).unwrap(), r#""a.pkg.tar.zst""#);
    }

    #[test]
    fn package_names_accept_table() {
        for good in [
            "vim",
            "a",
            "0ad",
            "lib32-glibc",
            "gtk3",
            "python-pyqt5",
            "libc++",
            "libstdc++-docs",
            "xorg-server@2",
            "_private",
            "+plus",
            "@scoped",
            "R",
            "Pillow",
            "foo.bar",
            "a.",
            "a-",
            "perl-Image-ExifTool",
        ] {
            assert!(good.parse::<PackageName>().is_ok(), "{good:?}");
        }
        assert!("a".repeat(PACKAGE_NAME_MAX).parse::<PackageName>().is_ok());
    }

    #[test]
    fn package_names_refuse_table() {
        for bad in HOSTILE {
            assert!(bad.parse::<PackageName>().is_err(), "{bad:?}");
        }
        assert_eq!(
            "a".repeat(PACKAGE_NAME_MAX + 1).parse::<PackageName>(),
            Err(IdentError::TooLong {
                max: PACKAGE_NAME_MAX
            })
        );
        assert_eq!("".parse::<PackageName>(), Err(IdentError::Empty));
        assert_eq!("-x".parse::<PackageName>(), Err(IdentError::BadStart('-')));
        assert_eq!(".x".parse::<PackageName>(), Err(IdentError::BadStart('.')));
        assert_eq!("a b".parse::<PackageName>(), Err(IdentError::BadChar(' ')));
        assert_eq!("a/b".parse::<PackageName>(), Err(IdentError::BadChar('/')));
    }

    #[test]
    fn repo_names_accept_table() {
        for good in [
            "core",
            "extra",
            "multilib",
            "core-testing",
            "chaotic-aur",
            "hyprnux-core",
            "cachyos-v3",
            "my.repo_1",
            "A",
            "locals",
            "optionsx",
        ] {
            assert!(good.parse::<RepoName>().is_ok(), "{good:?}");
        }
        assert!("a".repeat(REPO_NAME_MAX).parse::<RepoName>().is_ok());
    }

    #[test]
    fn repo_names_refuse_table() {
        for bad in HOSTILE {
            assert!(bad.parse::<RepoName>().is_err(), "{bad:?}");
        }
        for bad in ["a@b", "a+b", "x:y"] {
            assert!(bad.parse::<RepoName>().is_err(), "{bad:?}");
        }
        assert_eq!(
            "local".parse::<RepoName>(),
            Err(IdentError::Reserved("local"))
        );
        assert_eq!(
            "options".parse::<RepoName>(),
            Err(IdentError::Reserved("options"))
        );
        assert_eq!(
            "a".repeat(REPO_NAME_MAX + 1).parse::<RepoName>(),
            Err(IdentError::TooLong { max: REPO_NAME_MAX })
        );
    }

    #[test]
    fn repo_pkg_round_trips_as_repo_slash_name() {
        let pkg: RepoPkg = "extra/vlc".parse().unwrap();
        assert_eq!(pkg.repo().as_str(), "extra");
        assert_eq!(pkg.name().as_str(), "vlc");
        assert_eq!(pkg.to_string(), "extra/vlc");
        assert_eq!(pkg.to_string().parse::<RepoPkg>().unwrap(), pkg);
    }

    #[test]
    fn repo_pkg_refuse_table() {
        for bad in [
            "",
            "vlc",
            "/",
            "/vlc",
            "extra/",
            "extra//vlc",
            "extra/a/b",
            "extra/-x",
            "extra/--",
            "extra/a b",
            "extra/../x",
            "../extra/x",
            "-extra/x",
            "local/x",
            // What would be an option, or a second argument, to pacman.
            "-Syu",
            "--noconfirm",
            "extra/--root=/x",
            "a b/c",
            "extra/vlc\n",
            "extra\n/vlc",
            "extra/caf\u{e9}",
            " extra/vlc",
        ] {
            assert!(bad.parse::<RepoPkg>().is_err(), "{bad:?}");
        }
        assert_eq!("vlc".parse::<RepoPkg>(), Err(IdentError::MissingSlash));
        let long = format!("extra/{}", "a".repeat(PACKAGE_NAME_MAX + 1));
        assert!(long.parse::<RepoPkg>().is_err());
    }

    #[test]
    fn source_ids_are_a_closed_set_with_stable_spellings() {
        for source in SourceId::ALL {
            assert_eq!(source.as_str().parse::<SourceId>(), Ok(source));
            let json = serde_json::to_string(&source).unwrap();
            assert_eq!(json, format!("\"{source}\""));
            assert_eq!(serde_json::from_str::<SourceId>(&json).unwrap(), source);
        }
        assert_eq!(
            SourceId::ALL.map(SourceId::as_str),
            ["pacman", "flatpak", "appimage", "snap", "aur", "apt"]
        );
        for bad in HOSTILE.iter().copied().chain([
            "Pacman",
            "PACMAN",
            " pacman",
            "pacman ",
            "pacman\0",
            "app-image",
            "AppImage",
            "dnf",
            "../pacman",
            "pacman/aur",
            "pac\u{43c}an",
        ]) {
            assert_eq!(bad.parse::<SourceId>(), Err(IdentError::Unknown), "{bad:?}");
            let json = serde_json::to_string(bad).unwrap();
            assert!(serde_json::from_str::<SourceId>(&json).is_err(), "{bad:?}");
        }
        assert!(serde_json::from_str::<SourceId>("0").is_err());
    }

    #[test]
    fn app_ids_accept_table() {
        for good in [
            "org.mozilla.firefox",
            "org.gnome.Nautilus",
            "vlc.desktop",
            "org.kde.krita.desktop",
            "com.github.tchx84.Flatseal",
            "io.github.some_user.app-name",
            "org.0ad.zeroad",
            "a.b",
            "A_b.C-d",
            "a.-b",
        ] {
            assert_eq!(good.parse::<AppId>().unwrap().as_str(), good);
        }
        let edge = format!("a.{}", "b".repeat(APP_ID_MAX - 2));
        assert!(edge.parse::<AppId>().is_ok());
    }

    #[test]
    fn app_ids_refuse_table() {
        for bad in HOSTILE {
            assert!(bad.parse::<AppId>().is_err(), "{bad:?}");
        }
        for bad in [
            "firefox",
            "org..mozilla",
            "org.mozilla.",
            ".org.mozilla",
            "-org.mozilla",
            "org.mozilla/firefox",
            "org/mozilla.firefox",
            "../org.mozilla",
            "org.mozilla.firefox\0",
            "org.mozilla.firefox\n",
            "org.mozilla firefox",
            "org.mozilla.fire\u{f6}x",
            "org.mozilla.firefox+",
            "org.mozilla:firefox",
            "org.mozilla.*",
            "hyprnux-store://app/org.x",
        ] {
            assert!(bad.parse::<AppId>().is_err(), "{bad:?}");
        }
        assert_eq!("".parse::<AppId>(), Err(IdentError::Empty));
        assert_eq!("-a.b".parse::<AppId>(), Err(IdentError::BadStart('-')));
        assert_eq!(".a.b".parse::<AppId>(), Err(IdentError::BadStart('.')));
        assert_eq!("a.b.".parse::<AppId>(), Err(IdentError::BadEnd('.')));
        assert_eq!("a..b".parse::<AppId>(), Err(IdentError::EmptyPart));
        assert_eq!("..".parse::<AppId>(), Err(IdentError::BadStart('.')));
        assert_eq!("a/b.c".parse::<AppId>(), Err(IdentError::BadChar('/')));
        assert_eq!("a b.c".parse::<AppId>(), Err(IdentError::BadChar(' ')));
        assert_eq!("a\0.b".parse::<AppId>(), Err(IdentError::BadChar('\0')));
        assert_eq!(
            "firefox".parse::<AppId>(),
            Err(IdentError::TooFewParts { min: 2 })
        );
        assert_eq!(
            format!("a.{}", "b".repeat(APP_ID_MAX - 1)).parse::<AppId>(),
            Err(IdentError::TooLong { max: APP_ID_MAX })
        );
        let ok: AppId = serde_json::from_str(r#""org.mozilla.firefox""#).unwrap();
        assert_eq!(
            serde_json::to_string(&ok).unwrap(),
            r#""org.mozilla.firefox""#
        );
        for bad in [
            r#""""#,
            r#""-a.b""#,
            r#""a..b""#,
            r#""a/b.c""#,
            r#""firefox""#,
            "7",
        ] {
            assert!(serde_json::from_str::<AppId>(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_list_of_app_ids_keeps_the_valid_ones_and_counts_the_rest() {
        let (ids, skipped) = AppId::parse_each([
            "org.mozilla.firefox",
            "firefox",
            "vlc.desktop",
            "org.gnome.Maps\n",
            "",
            "org.kde.krita.desktop",
            "org..x",
        ]);
        let kept: Vec<&str> = ids.iter().map(AppId::as_str).collect();
        assert_eq!(
            kept,
            [
                "org.mozilla.firefox",
                "vlc.desktop",
                "org.kde.krita.desktop"
            ]
        );
        assert_eq!(skipped, 4);
        assert_eq!(AppId::parse_each(Vec::<String>::new()), (vec![], 0));
    }

    #[test]
    fn serde_goes_through_the_parsers() {
        let pkg: RepoPkg = serde_json::from_str(r#""extra/vlc""#).unwrap();
        assert_eq!(serde_json::to_string(&pkg).unwrap(), r#""extra/vlc""#);
        // A plain derive would accept all of these.
        for bad in [r#""-x""#, r#""extra/--""#, r#""a b/c""#, r#""""#, r#"7"#] {
            assert!(serde_json::from_str::<RepoPkg>(bad).is_err(), "{bad}");
        }
        assert!(serde_json::from_str::<PackageName>(r#""--""#).is_err());
        assert!(serde_json::from_str::<RepoName>(r#""local""#).is_err());
        let name: PackageName = serde_json::from_str(r#""libc++""#).unwrap();
        assert_eq!(name.as_str(), "libc++");
        let names: Vec<PackageName> = serde_json::from_str(r#"["a","b"]"#).unwrap();
        assert_eq!(names.len(), 2);
        assert!(serde_json::from_str::<Vec<PackageName>>(r#"["a","-b"]"#).is_err());
    }

    #[test]
    fn remote_names_accept_and_refuse_table() {
        for good in [
            "flathub",
            "flathub-beta",
            "gnome-nightly",
            "my_remote.1",
            "A",
        ] {
            assert_eq!(good.parse::<RemoteName>().unwrap().as_str(), good);
        }
        for bad in HOSTILE {
            assert!(bad.parse::<RemoteName>().is_err(), "{bad:?}");
        }
        assert_eq!("-x".parse::<RemoteName>(), Err(IdentError::BadStart('-')));
        assert_eq!("a@b".parse::<RemoteName>(), Err(IdentError::BadChar('@')));
        assert!("a"
            .repeat(REMOTE_NAME_MAX + 1)
            .parse::<RemoteName>()
            .is_err());
        assert!(serde_json::from_str::<RemoteName>(r#""../x""#).is_err());
    }

    #[test]
    fn flatpak_installations_are_a_closed_set() {
        for (installation, json) in [
            (FlatpakInstallation::User, r#""user""#),
            (FlatpakInstallation::System, r#""system""#),
        ] {
            assert_eq!(serde_json::to_string(&installation).unwrap(), json);
            assert_eq!(
                serde_json::from_str::<FlatpakInstallation>(json).unwrap(),
                installation
            );
        }
        for bad in [r#""User""#, r#""default""#, r#""""#] {
            assert!(
                serde_json::from_str::<FlatpakInstallation>(bad).is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn flatpak_refs_accept_table() {
        for (good, kind, id, arch, branch) in [
            (
                "app/org.mozilla.firefox/x86_64/stable",
                FlatpakKind::App,
                "org.mozilla.firefox",
                "x86_64",
                "stable",
            ),
            (
                "runtime/org.freedesktop.Platform/aarch64/24.08",
                FlatpakKind::Runtime,
                "org.freedesktop.Platform",
                "aarch64",
                "24.08",
            ),
            (
                "app/com.github.tchx84.Flatseal/x86_64/beta",
                FlatpakKind::App,
                "com.github.tchx84.Flatseal",
                "x86_64",
                "beta",
            ),
            (
                "app/io.github.some_user.app-name/x86_64/master",
                FlatpakKind::App,
                "io.github.some_user.app-name",
                "x86_64",
                "master",
            ),
        ] {
            let parsed: FlatpakRef = good.parse().unwrap();
            assert_eq!(parsed.as_str(), good);
            assert_eq!(parsed.kind(), kind);
            assert_eq!(
                (parsed.id(), parsed.arch(), parsed.branch()),
                (id, arch, branch)
            );
        }
    }

    #[test]
    fn flatpak_refs_refuse_table() {
        for bad in HOSTILE {
            assert!(bad.parse::<FlatpakRef>().is_err(), "{bad:?}");
        }
        for bad in [
            "org.mozilla.firefox",
            "app/org.mozilla.firefox",
            "app/org.mozilla.firefox/x86_64",
            "app/org.mozilla.firefox/x86_64/stable/x",
            "extension/org.mozilla.firefox/x86_64/stable",
            "App/org.mozilla.firefox/x86_64/stable",
            "app/org.mozilla/x86_64/stable",
            "app/org..firefox/x86_64/stable",
            "app/org.mozilla.firefox./x86_64/stable",
            "app/org.0ad.zeroad/x86_64/stable",
            "app/org.my-org.app/x86_64/stable",
            "app/org.mozilla.fire fox/x86_64/stable",
            "app/-org.mozilla.firefox/x86_64/stable",
            "app/org.mozilla.firefox//stable",
            "app/org.mozilla.firefox/x86-64/stable",
            "app/org.mozilla.firefox/x86_64/",
            "app/org.mozilla.firefox/x86_64/-stable",
            "app/org.mozilla.firefox/x86_64/.stable",
            "app/org.mozilla.firefox/x86_64/st able",
            "app/../x86_64/stable",
            "/app/org.mozilla.firefox/x86_64/stable",
        ] {
            assert!(bad.parse::<FlatpakRef>().is_err(), "{bad:?}");
        }
        let long = format!("app/a.b.{}/x86_64/stable", "c".repeat(FLATPAK_ID_MAX));
        assert!(long.parse::<FlatpakRef>().is_err());
        let ok: FlatpakRef =
            serde_json::from_str(r#""app/org.mozilla.firefox/x86_64/stable""#).unwrap();
        assert_eq!(
            serde_json::to_string(&ok).unwrap(),
            r#""app/org.mozilla.firefox/x86_64/stable""#
        );
        assert!(serde_json::from_str::<FlatpakRef>(r#""app/x/x86_64/stable""#).is_err());
    }

    #[test]
    fn desktop_file_names_are_plain_files_of_the_applications_folder() {
        for good in [
            "firefox.desktop",
            "org.mozilla.firefox.desktop",
            "a.desktop",
            "libreoffice-writer.desktop",
            "my_app+beta@2.desktop",
            "x.y.desktop",
            &format!("{}.desktop", "a".repeat(DESKTOP_FILE_NAME_MAX - 8)),
        ] {
            assert_eq!(good.parse::<DesktopFileName>().unwrap().as_str(), good);
        }
        for (bad, why) in [
            ("", IdentError::Empty),
            ("-rf.desktop", IdentError::BadStart('-')),
            (".hidden.desktop", IdentError::BadStart('.')),
            ("a/b.desktop", IdentError::BadChar('/')),
            ("../x.desktop", IdentError::BadStart('.')),
            ("sub/../x.desktop", IdentError::BadChar('/')),
            ("a b.desktop", IdentError::BadChar(' ')),
            ("a;b.desktop", IdentError::BadChar(';')),
            ("caf\u{e9}.desktop", IdentError::BadChar('\u{e9}')),
            ("a\nb.desktop", IdentError::BadChar('\n')),
            ("a\0b.desktop", IdentError::BadChar('\0')),
            ("firefox", IdentError::Unknown),
            ("firefox.desktop.bak", IdentError::Unknown),
            (".desktop", IdentError::BadStart('.')),
            (
                &format!("{}.desktop", "a".repeat(DESKTOP_FILE_NAME_MAX - 7)),
                IdentError::TooLong {
                    max: DESKTOP_FILE_NAME_MAX,
                },
            ),
        ] {
            assert_eq!(bad.parse::<DesktopFileName>(), Err(why), "{bad:?}");
        }
        for bad in HOSTILE {
            assert!(bad.parse::<DesktopFileName>().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn snap_names_accept_and_refuse_table() {
        for good in [
            "firefox",
            "vlc",
            "code",
            "gnome-42-2204",
            "a1",
            "0ad",
            "x-y-z",
        ] {
            assert_eq!(good.parse::<SnapName>().unwrap().as_str(), good);
        }
        for bad in HOSTILE {
            assert!(bad.parse::<SnapName>().is_err(), "{bad:?}");
        }
        for bad in [
            "a", "Firefox", "fire_fox", "fire.fox", "a--b", "ab-", "-ab", "123", "a b",
        ] {
            assert!(bad.parse::<SnapName>().is_err(), "{bad:?}");
        }
        assert_eq!(
            "a".parse::<SnapName>(),
            Err(IdentError::TooShort { min: 2 })
        );
        assert_eq!("ab-".parse::<SnapName>(), Err(IdentError::BadEnd('-')));
        assert_eq!("123".parse::<SnapName>(), Err(IdentError::NoLetter));
        assert!("a".repeat(SNAP_NAME_MAX + 1).parse::<SnapName>().is_err());
        assert!("a".repeat(SNAP_NAME_MAX).parse::<SnapName>().is_ok());
    }

    #[test]
    fn appimage_names_accept_and_refuse_table() {
        for good in [
            "Foo.AppImage",
            "Foo-2.AppImage",
            "Foo-17.AppImage",
            "Krita.AppImage",
            "Visual-Studio-Code.AppImage",
            "a.AppImage",
            "0ad.AppImage",
            "2048-2.AppImage",
            "kdenlive+1_x.AppImage",
        ] {
            assert_eq!(good.parse::<AppImageName>().unwrap().as_str(), good);
        }
        for bad in HOSTILE {
            assert!(bad.parse::<AppImageName>().is_err(), "{bad:?}");
        }
        for (bad, why) in [
            ("Foo-1.2.3-x86_64.AppImage", IdentError::BadChar('.')),
            ("Foo-1.2.AppImage", IdentError::BadChar('.')),
            ("Foo-x86_64.AppImage", IdentError::Versioned),
            ("Foo-AARCH64.AppImage", IdentError::Versioned),
            ("Foo-x86-64.AppImage", IdentError::Versioned),
            ("Foo-12-3.AppImage", IdentError::Versioned),
            ("Foo-1.AppImage", IdentError::BadCounter),
            ("Foo-0.AppImage", IdentError::BadCounter),
            ("Foo-02.AppImage", IdentError::BadCounter),
            ("Foo-.AppImage", IdentError::BadEnd('-')),
            ("Foo--2.AppImage", IdentError::EmptyPart),
            (".AppImage", IdentError::BadStart('.')),
            ("a.appimage", IdentError::NotAPackageFile),
            ("a.AppImage.part", IdentError::NotAPackageFile),
            ("Krita", IdentError::NotAPackageFile),
            ("a/b.AppImage", IdentError::BadChar('/')),
            ("../a.AppImage", IdentError::BadStart('.')),
            ("-a.AppImage", IdentError::BadStart('-')),
            (".a.AppImage", IdentError::BadStart('.')),
            ("a b.AppImage", IdentError::BadChar(' ')),
        ] {
            assert_eq!(bad.parse::<AppImageName>(), Err(why), "{bad:?}");
        }
        let long = format!("{}.AppImage", "a".repeat(APPIMAGE_NAME_MAX));
        assert!(long.parse::<AppImageName>().is_err());
    }

    #[test]
    fn plain_file_names_are_accepted() {
        for good in [
            "PKGBUILD",
            ".SRCINFO",
            "foo.install",
            "0001-fix-build.patch",
            "yay_12.4.2_x86_64.tar.gz",
            "libfoo++@2.tar.xz",
            "a",
            &"x".repeat(RECIPE_FILE_NAME_MAX),
        ] {
            assert_eq!(good.parse::<RecipeFileName>().unwrap().as_str(), good);
        }
    }

    #[test]
    fn paths_options_and_odd_bytes_are_refused() {
        for (bad, why) in [
            ("", IdentError::Empty),
            (".", IdentError::Reserved(".")),
            ("..", IdentError::Reserved("..")),
            ("-rf", IdentError::BadStart('-')),
            ("a/b", IdentError::BadChar('/')),
            ("../x", IdentError::BadChar('/')),
            ("a b", IdentError::BadChar(' ')),
            ("a~", IdentError::BadChar('~')),
            ("a?b=c", IdentError::BadChar('?')),
            ("caf\u{e9}", IdentError::BadChar('\u{e9}')),
            ("a\nb", IdentError::BadChar('\n')),
            (
                &"x".repeat(RECIPE_FILE_NAME_MAX + 1),
                IdentError::TooLong {
                    max: RECIPE_FILE_NAME_MAX,
                },
            ),
        ] {
            assert_eq!(bad.parse::<RecipeFileName>(), Err(why), "{bad:?}");
        }
    }

    #[test]
    fn a_source_name_is_never_a_path_a_hidden_file_or_an_option() {
        for (bad, why) in [
            ("../x", IdentError::BadChar('/')),
            ("/etc/x", IdentError::BadChar('/')),
            ("x/../../y", IdentError::BadChar('/')),
            ("-rf", IdentError::BadStart('-')),
            (".hidden", IdentError::BadStart('.')),
            (".SRCINFO", IdentError::BadStart('.')),
            (".", IdentError::Reserved(".")),
            ("..", IdentError::Reserved("..")),
            // Lookalike slashes: DIVISION SLASH, FULLWIDTH SOLIDUS,
            // FRACTION SLASH.
            ("a\u{2215}b", IdentError::BadChar('\u{2215}')),
            ("a\u{ff0f}b", IdentError::BadChar('\u{ff0f}')),
            ("a\u{2044}b", IdentError::BadChar('\u{2044}')),
            ("a\\b", IdentError::BadChar('\\')),
            ("a\0b", IdentError::BadChar('\0')),
            ("a\u{7f}b", IdentError::BadChar('\u{7f}')),
            ("a\u{202e}b", IdentError::BadChar('\u{202e}')),
            ("C:x", IdentError::BadChar(':')),
            ("~", IdentError::BadChar('~')),
            ("", IdentError::Empty),
            (
                &"x".repeat(RECIPE_FILE_NAME_MAX + 1),
                IdentError::TooLong {
                    max: RECIPE_FILE_NAME_MAX,
                },
            ),
        ] {
            assert_eq!(bad.parse::<SourceFileName>(), Err(why), "{bad:?}");
        }
    }

    #[test]
    fn a_source_name_lands_directly_under_its_folder() {
        let srcdest = Path::new("/build/srcdest");
        for good in [
            "yay_12.4.2_x86_64.tar.gz",
            "foo..bar",
            "a.",
            "x@1+2",
            &"x".repeat(RECIPE_FILE_NAME_MAX),
        ] {
            let name: SourceFileName = good.parse().unwrap();
            let components: Vec<Component> = Path::new(name.as_str()).components().collect();
            assert!(matches!(components[..], [Component::Normal(_)]), "{good:?}");
            let path = name.path_in(srcdest);
            assert_eq!(path.parent(), Some(srcdest), "{good:?}");
            assert_eq!(name.as_recipe_file().as_str(), good);
        }
    }

    #[test]
    fn the_shared_plain_name_rule_has_one_switch_per_option() {
        let rule = |text: &str, max: usize, extra: &[char], dot_start: bool| {
            plain_file_name(text, max, extra, dot_start)
        };
        // The base rule: ASCII alphanumerics and `. _ + @ -`, never `/`.
        for good in ["a", "a.b_c+d@e-f", "A1", "a-"] {
            assert_eq!(rule(good, 16, &[], false), Ok(()), "{good:?}");
            assert_eq!(rule(good, 16, &[], true), Ok(()), "{good:?}");
        }
        for (bad, why) in [
            ("", IdentError::Empty),
            ("a/b", IdentError::BadChar('/')),
            ("a b", IdentError::BadChar(' ')),
            ("a\0b", IdentError::BadChar('\0')),
            ("caf\u{e9}", IdentError::BadChar('\u{e9}')),
            ("a:b", IdentError::BadChar(':')),
            ("-a", IdentError::BadStart('-')),
        ] {
            for dot_start in [false, true] {
                assert_eq!(rule(bad, 16, &[], dot_start), Err(why.clone()), "{bad:?}");
            }
        }
        // `max` counts bytes and is inclusive.
        assert_eq!(rule("aaaa", 4, &[], false), Ok(()));
        assert_eq!(
            rule("aaaaa", 4, &[], false),
            Err(IdentError::TooLong { max: 4 })
        );
        // `extra` widens the set, and only by what it names.
        assert_eq!(rule("1:a", 16, &[':'], false), Ok(()));
        assert_eq!(rule("1:a", 16, &[], false), Err(IdentError::BadChar(':')));
        assert_eq!(
            rule("1:a~", 16, &[':'], false),
            Err(IdentError::BadChar('~'))
        );
        assert_eq!(rule("a=b", 16, &[':', '='], false), Ok(()));
        // `extra` never lets a leading `-` through.
        assert_eq!(
            rule("-a", 16, &['-'], false),
            Err(IdentError::BadStart('-'))
        );
        // `dot_start` false: a leading `.` is refused as a start, before the
        // characters are looked at.
        for bad in [".", "..", ".hidden", ".a/b"] {
            assert_eq!(
                rule(bad, 16, &[], false),
                Err(IdentError::BadStart('.')),
                "{bad:?}"
            );
        }
        // `dot_start` true: a leading `.` is fine except `.` and `..`
        // themselves, and the characters are still checked.
        assert_eq!(rule(".hidden", 16, &[], true), Ok(()));
        assert_eq!(rule("..a", 16, &[], true), Ok(()));
        assert_eq!(rule(".", 16, &[], true), Err(IdentError::Reserved(".")));
        assert_eq!(rule("..", 16, &[], true), Err(IdentError::Reserved("..")));
        assert_eq!(rule(".a/b", 16, &[], true), Err(IdentError::BadChar('/')));
        // The three file-name types and the package name are this rule with
        // their own options.
        assert!("1:a-2.pkg.tar.zst".parse::<PackageFileName>().is_ok());
        assert!("1:a".parse::<PackageName>().is_err());
        assert!(".SRCINFO".parse::<RecipeFileName>().is_ok());
        assert!(".SRCINFO".parse::<SourceFileName>().is_err());
        assert!(".SRCINFO".parse::<PackageName>().is_err());
    }

    #[test]
    fn an_aur_base_is_a_package_name_of_its_own_type() {
        let base: AurBase = "fooview".parse().unwrap();
        assert_eq!(base.as_str(), "fooview");
        assert_eq!(base.to_string(), "fooview");
        let name: PackageName = "fooview".parse().unwrap();
        assert_eq!(base.as_package_name(), &name);
        assert_eq!(AurBase::new(name), base);
        for bad in HOSTILE {
            assert!(bad.parse::<AurBase>().is_err(), "{bad:?}");
        }
    }

    /// aurweb's rule at the untrusted edge: what `PackageName` takes but
    /// aurweb refuses is refused too, by `FromStr` and by serde alike.
    #[test]
    fn an_aur_base_from_outside_keeps_to_aurweb_rule() {
        for (bad, why) in [
            ("Foo", IdentError::BadStart('F')),
            ("fooView", IdentError::BadChar('V')),
            ("FOO", IdentError::BadStart('F')),
            (".foo", IdentError::BadStart('.')),
            ("+foo", IdentError::BadStart('+')),
            ("-foo", IdentError::BadStart('-')),
            ("_foo", IdentError::BadStart('_')),
            ("foo@bar", IdentError::BadChar('@')),
            ("@foo", IdentError::BadStart('@')),
            ("", IdentError::Empty),
        ] {
            assert_eq!(bad.parse::<AurBase>(), Err(why.clone()), "{bad:?}");
            let quoted = serde_json::to_string(bad).unwrap();
            assert_eq!(read::<AurBase>(&quoted), None, "{bad:?}");
            // Some of them are valid package names: only the base is held
            // to aurweb's rule.
            let _ = bad.parse::<PackageName>();
        }
        assert!("foo@bar".parse::<PackageName>().is_ok());
        assert!("_foo".parse::<PackageName>().is_ok());
        for good in ["0ad", "foo", "foo-git", "lib32-foo", "foo.bar+baz_1-2", "9"] {
            let base: AurBase = good.parse().unwrap();
            assert_eq!(base.as_str(), good);
            let quoted = serde_json::to_string(good).unwrap();
            assert_eq!(json(&base), quoted);
            assert_eq!(read::<AurBase>(&quoted), Some(base), "{good:?}");
        }
        let longest = "a".repeat(PACKAGE_NAME_MAX);
        assert!(longest.parse::<AurBase>().is_ok());
        let long = "a".repeat(PACKAGE_NAME_MAX + 1);
        assert_eq!(
            long.parse::<AurBase>(),
            Err(IdentError::TooLong {
                max: PACKAGE_NAME_MAX
            })
        );
        // The trusted constructor is infallible: a name the store holds.
        let held: PackageName = "Foo".parse().unwrap();
        assert_eq!(AurBase::new(held).as_str(), "Foo");
    }

    /// `value` as JSON, and `json` read back as `T` (`None` when refused).
    fn json<T: Serialize>(value: &T) -> String {
        serde_json::to_string(value).unwrap()
    }

    fn read<T: serde::de::DeserializeOwned>(json: &str) -> Option<T> {
        serde_json::from_str(json).ok()
    }

    #[test]
    fn the_aur_names_travel_as_their_text_and_are_parsed_again() {
        let base: AurBase = "fooview".parse().unwrap();
        assert_eq!(json(&base), "\"fooview\"");
        assert_eq!(read::<AurBase>("\"fooview\""), Some(base));
        let file: RecipeFileName = ".SRCINFO".parse().unwrap();
        assert_eq!(json(&file), "\".SRCINFO\"");
        assert_eq!(read::<RecipeFileName>("\".SRCINFO\""), Some(file));
        let source: SourceFileName = "foo-1.0.tar.gz".parse().unwrap();
        assert_eq!(read::<SourceFileName>(&json(&source)), Some(source));
        for bad in HOSTILE {
            let quoted = serde_json::to_string(bad).unwrap();
            assert_eq!(read::<AurBase>(&quoted), None, "{bad:?}");
            assert_eq!(read::<SourceFileName>(&quoted), None, "{bad:?}");
            if *bad != ".hidden" {
                assert_eq!(read::<RecipeFileName>(&quoted), None, "{bad:?}");
            }
        }
        for bad in ["1", "null", "[\"a\"]", "{\"a\":1}"] {
            assert_eq!(read::<AurBase>(bad), None, "{bad}");
            assert_eq!(read::<RecipeFileName>(bad), None, "{bad}");
        }
        let long = format!("\"{}\"", "a".repeat(RECIPE_FILE_NAME_MAX + 1));
        assert_eq!(read::<RecipeFileName>(&long), None);
        let longest = format!("\"{}\"", "a".repeat(RECIPE_FILE_NAME_MAX));
        assert!(read::<RecipeFileName>(&longest).is_some());
        let long = format!("\"{}\"", "a".repeat(PACKAGE_NAME_MAX + 1));
        assert_eq!(read::<AurBase>(&long), None);
        let longest = format!("\"{}\"", "a".repeat(PACKAGE_NAME_MAX));
        assert!(read::<AurBase>(&longest).is_some());
    }

    #[test]
    fn a_sha256_is_64_lowercase_hex_digits() {
        let text = "0123456789abcdef".repeat(4);
        let sum: Sha256Hex = text.parse().unwrap();
        assert_eq!(sum.to_hex(), text);
        assert_eq!(sum.as_bytes()[..2], [0x01, 0x23]);
        assert_eq!(Sha256Hex::from_bytes(*sum.as_bytes()), sum);
        assert_eq!(json(&sum), format!("\"{text}\""));
        assert_eq!(read::<Sha256Hex>(&json(&sum)), Some(sum));
        for bad in [
            text.to_uppercase(),
            text[1..].to_string(),
            format!("{text}0"),
            format!("{}g", &text[1..]),
            format!(" {}", &text[1..]),
            String::new(),
        ] {
            assert_eq!(
                bad.parse::<Sha256Hex>(),
                Err(HexError { digits: 64 }),
                "{bad}"
            );
            assert_eq!(read::<Sha256Hex>(&format!("\"{bad}\"")), None, "{bad}");
        }
        assert_eq!(read::<Sha256Hex>("64"), None);
    }

    #[test]
    fn a_source_sum_is_a_pinning_algorithm_and_its_digest() {
        let cases = [
            (SourceSumAlgo::Sha256, "sha256", 64),
            (SourceSumAlgo::Sha512, "sha512", 128),
            (SourceSumAlgo::B2, "b2", 128),
        ];
        for (algo, name, digits) in cases {
            let hex = "a".repeat(digits);
            let line = format!("{{\"algo\":\"{name}\",\"hex\":\"{hex}\"}}");
            let sum: SourceSum = read(&line).unwrap();
            assert_eq!(sum.algo(), algo);
            assert_eq!(sum.as_bytes().len(), digits / 2);
            assert_eq!(json(&sum), line);
            assert_eq!(SourceSum::parse(algo, &hex), Ok(sum));
            for (other, _, other_digits) in cases {
                if other_digits != digits {
                    assert_eq!(
                        SourceSum::parse(other, &hex),
                        Err(HexError {
                            digits: other_digits
                        })
                    );
                }
            }
            for bad in [
                format!("{{\"algo\":\"{name}\",\"hex\":\"{}\"}}", "A".repeat(digits)),
                format!(
                    "{{\"algo\":\"{name}\",\"hex\":\"{}\"}}",
                    "a".repeat(digits - 1)
                ),
                format!(
                    "{{\"algo\":\"{name}\",\"hex\":\"{}\"}}",
                    "a".repeat(digits + 2)
                ),
                format!("{{\"algo\":\"{name}\"}}"),
                format!("{{\"hex\":\"{hex}\"}}"),
                format!("{{\"algo\":\"{name}\",\"hex\":\"{hex}\",\"skip\":true}}"),
                format!("{{\"algo\":\"{}\",\"hex\":\"{hex}\"}}", name.to_uppercase()),
            ] {
                assert_eq!(read::<SourceSum>(&bad), None, "{bad}");
            }
        }
        // The weak sums and SKIP never pin a download.
        for algo in ["md5", "sha1", "sha224", "sha384", "ck", "SKIP"] {
            let line = format!("{{\"algo\":\"{algo}\",\"hex\":\"{}\"}}", "a".repeat(64));
            assert_eq!(read::<SourceSum>(&line), None, "{algo}");
        }
    }

    #[test]
    fn a_git_object_id_is_full_lowercase_hex_of_one_format() {
        let sha1 = "0123abcd".repeat(5);
        let sha256 = "0123abcd".repeat(8);
        let one: GitObjectId = sha1.parse().unwrap();
        let two: GitObjectId = sha256.parse().unwrap();
        assert!(matches!(one, GitObjectId::Sha1(_)));
        assert!(matches!(two, GitObjectId::Sha256(_)));
        assert!(!one.same_format(&two));
        assert_eq!(json(&one), format!("\"{sha1}\""));
        assert_eq!(read::<GitObjectId>(&json(&two)), Some(two));
        let commit: CommitId = read(&json(&one)).unwrap();
        let tree: TreeHash = read(&json(&two)).unwrap();
        assert_eq!((commit.id(), tree.id()), (one, two));
        for bad in [
            &sha1[1..],
            &sha256[1..],
            &sha256[..48],
            "0123abc",
            "",
            &sha1.to_uppercase(),
            &format!("{sha1}0"),
        ] {
            assert_eq!(bad.parse::<GitObjectId>(), Err(GitObjectIdError), "{bad}");
            assert_eq!(read::<CommitId>(&format!("\"{bad}\"")), None, "{bad}");
            assert_eq!(read::<TreeHash>(&format!("\"{bad}\"")), None, "{bad}");
        }
    }

    #[test]
    fn a_ref_name_is_a_plain_tag_or_branch() {
        for good in ["main", "v1.2.3", "release/2", "a_b+c-d", ".x"] {
            let name: RefName = good.parse().unwrap();
            assert_eq!(name.as_str(), good);
            assert_eq!(read::<RefName>(&json(&name)), Some(name));
        }
        let longest = "a".repeat(REF_NAME_MAX);
        assert!(longest.parse::<RefName>().is_ok());
        for bad in [
            "",
            "-x",
            "a..b",
            "..",
            "a b",
            "a\nb",
            "a:b",
            "a~1",
            "a^",
            "a@{0}",
            "caf\u{e9}",
            &"a".repeat(REF_NAME_MAX + 1),
        ] {
            assert!(bad.parse::<RefName>().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_git_ref_names_its_kind_and_value() {
        let commit = "0123abcd".repeat(5);
        let cases = [
            (GitRef::Default, "{\"kind\":\"default\"}".to_string()),
            (
                GitRef::Commit(commit.parse().unwrap()),
                format!("{{\"kind\":\"commit\",\"value\":\"{commit}\"}}"),
            ),
            (
                GitRef::Tag("v1".parse().unwrap()),
                "{\"kind\":\"tag\",\"value\":\"v1\"}".to_string(),
            ),
            (
                GitRef::Branch("main".parse().unwrap()),
                "{\"kind\":\"branch\",\"value\":\"main\"}".to_string(),
            ),
        ];
        for (reference, line) in cases {
            assert_eq!(json(&reference), line);
            assert_eq!(read::<GitRef>(&line), Some(reference));
        }
        for bad in [
            "{\"kind\":\"default\",\"value\":\"main\"}",
            "{\"kind\":\"tag\"}",
            "{\"kind\":\"tag\",\"value\":\"-x\"}",
            "{\"kind\":\"branch\",\"value\":\"a..b\"}",
            "{\"kind\":\"commit\",\"value\":\"0123abc\"}",
            "{\"kind\":\"revision\",\"value\":\"1\"}",
            "{\"kind\":\"tag\",\"value\":\"v1\",\"extra\":1}",
            "{\"value\":\"v1\"}",
            "\"default\"",
        ] {
            assert_eq!(read::<GitRef>(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_package_version_is_epoch_pkgver_and_pkgrel() {
        for good in ["1.0-1", "2:1.0.r12.gabc+x_y-3.1", "0-0", "1:a-10"] {
            let version: PackageVersion = good.parse().unwrap();
            assert_eq!(version.as_str(), good);
            assert_eq!(read::<PackageVersion>(&json(&version)), Some(version));
        }
        let longest = format!("123456789:{}-123456789.123456789", "a".repeat(PKGVER_MAX));
        assert!(longest.parse::<PackageVersion>().is_ok());
        for bad in [
            "1.0",
            "1.0-",
            "-1",
            "1.0-a",
            "1.0-1.2.3",
            "1.0-1.",
            "a:1.0-1",
            ":1.0-1",
            "1234567890:1.0-1",
            "1-0-1",
            "1:2:1.0-1",
            "1.0~rc1-1",
            "1.0@x-1",
            "1 0-1",
            "1.0-1234567890",
            &format!("{}-1", "a".repeat(PKGVER_MAX + 1)),
        ] {
            assert!(bad.parse::<PackageVersion>().is_err(), "{bad:?}");
        }
        for bad in HOSTILE {
            assert!(bad.parse::<PackageVersion>().is_err(), "{bad:?}");
        }
    }
}
